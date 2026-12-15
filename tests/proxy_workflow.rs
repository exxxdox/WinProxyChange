use std::io;

use tempfile::tempdir;
use win_proxy_change::latency::Route;
use win_proxy_change::{App, Backend, EnvValue, Profile, Scope, Settings};

#[test]
fn https_latency_routes_compare_the_effective_proxy_for_each_site() {
    let mut live = Settings {
        flags: 3,
        server: "Proxy.Example:8080".into(),
        bypass: "<local>;localhost;127.*;10.*;192.168.*;*.example.org;*example.com".into(),
        env: [
            Some(EnvValue::string("http://unrelated.test:80")),
            Some(EnvValue::string("http://proxy.example:8080/")),
            Some(EnvValue::string("localhost,.cloudflare.com:443,static.com")),
        ],
    };
    let proxy = Route::Http("proxy.example:8080".into());
    let google = "www.gstatic.com";
    let cloudflare = "speed.cloudflare.com";
    assert_eq!(live.system_route(google), proxy);
    assert_eq!(live.environment_route(google), Some(proxy.clone()));
    assert_eq!(live.environment_route(cloudflare), Some(Route::Direct));
    assert_eq!(live.system_route(cloudflare), proxy);
    live.bypass = "www.*.com".into();
    assert_eq!(live.system_route(google), Route::Direct);
    assert_eq!(live.system_route(cloudflare), proxy);
    live.bypass = "*.cloudflare.com;localhost".into();
    assert_eq!(live.system_route(cloudflare), Route::Direct);
    assert_eq!(live.system_route(google), proxy);
    live.env[2] = Some(EnvValue::string("gstatic.com:80"));
    assert_eq!(live.environment_route(google), Some(proxy));
    live.env[2] = Some(EnvValue::string("*"));
    assert_eq!(live.environment_route(google), Some(Route::Direct));
    // An automatic proxy can override the manual endpoint or its bypass rules.
    for flags in [5, 9, 7, 11] {
        live.flags = flags;
        assert_eq!(live.system_route(google), Route::Windows);
    }
    live.flags = 1;
    live.env[1] = None;
    live.env[2] = None;
    assert_eq!(live.system_route(google), Route::Direct);
    assert_eq!(live.environment_route(google), Some(Route::Direct));
}

#[test]
fn unsupported_environment_proxy_never_falls_back_to_the_system_route() {
    let mut live = Settings::default();
    for unsupported in [
        "socks5://localhost:1080",
        "http://user:password@host:8080",
        "http://localhost:0",
        "http://localhost:65536",
        "http://localhost/path",
        "host:8080;another:8000",
    ] {
        live.env[1] = Some(EnvValue::string(unsupported));
        assert_eq!(live.environment_route("www.gstatic.com"), None);
    }
    let mut expanded = EnvValue::string("%PROXY%");
    expanded.expandable = true;
    live.env[1] = Some(expanded.clone());
    assert_eq!(live.environment_route("www.gstatic.com"), None);
    live.env[1] = Some(EnvValue::string("[::1]:8888"));
    live.env[2] = Some(expanded);
    assert_eq!(live.environment_route("www.gstatic.com"), None);
    live.env[2] = None;
    assert_eq!(
        live.environment_route("www.gstatic.com"),
        Some(Route::Http("[::1]:8888".into()))
    );
}

#[derive(Default)]
struct FakeWindows {
    current: Settings,
    failures: usize,
    ignore_writes: bool,
    only_scope: Option<Scope>,
    unreadable: Option<Scope>,
    fail_before_environment: bool,
    interrupt_before_environment: bool,
    external_http_on_write: bool,
    external_server_on_failure: bool,
    external_wpad_on_failure: bool,
    unreadable_env_after_write: Option<usize>,
    unreadable_env: Option<usize>,
}

impl Backend for FakeWindows {
    fn read(&self, scope: Scope) -> io::Result<Settings> {
        if self.unreadable == Some(scope) {
            return Err(io::Error::other("read unavailable"));
        }
        if scope.includes_environment() && self.unreadable_env.is_some() {
            return Err(io::Error::other("one environment value is unreadable"));
        }
        assert!(self.only_scope.is_none_or(|expected| expected == scope));
        Ok(Settings {
            flags: if scope.includes_system() {
                self.current.flags
            } else {
                0
            },
            server: if scope.includes_system() {
                self.current.server.clone()
            } else {
                String::new()
            },
            bypass: if scope.includes_system() {
                self.current.bypass.clone()
            } else {
                String::new()
            },
            env: if scope.includes_environment() {
                self.current.env.clone()
            } else {
                [None, None, None]
            },
        })
    }

    fn read_environment_value_for_rollback(&self, index: usize) -> io::Result<Option<EnvValue>> {
        if self.unreadable_env == Some(index) {
            return Err(io::Error::other("environment value is unreadable"));
        }
        Ok(self.current.env[index].clone())
    }

    fn write(
        &mut self,
        scope: Scope,
        before: &Settings,
        settings: &Settings,
        applied: &mut Settings,
    ) -> io::Result<()> {
        assert!(self.only_scope.is_none_or(|expected| expected == scope));
        if std::mem::take(&mut self.external_http_on_write) {
            self.current.env[0] = Some(EnvValue::string("http://external.test:3128"));
        }
        if std::mem::take(&mut self.fail_before_environment) {
            return Err(io::Error::other("write failed before touching any store"));
        }
        if self.ignore_writes {
            return Ok(());
        }
        if scope.includes_system() {
            if before.flags != settings.flags {
                self.current.flags = settings.flags;
                applied.flags = settings.flags;
            }
            if before.server != settings.server {
                self.current.server.clone_from(&settings.server);
                applied.server.clone_from(&settings.server);
            }
            if before.bypass != settings.bypass {
                self.current.bypass.clone_from(&settings.bypass);
                applied.bypass.clone_from(&settings.bypass);
            }
        }
        if self.failures > 0 {
            self.failures -= 1;
            if std::mem::take(&mut self.external_server_on_failure) {
                self.current.server = "external.test:3128".into();
            }
            if std::mem::take(&mut self.external_wpad_on_failure) {
                self.current.flags |= 8;
            }
            return Err(io::Error::other("environment write failed"));
        }
        if scope.includes_environment() {
            assert!(
                !std::mem::take(&mut self.interrupt_before_environment),
                "simulated interruption before writing the environment"
            );
            for (((current, old), target), applied) in self
                .current
                .env
                .iter_mut()
                .zip(&before.env)
                .zip(&settings.env)
                .zip(&mut applied.env)
            {
                if old != target {
                    current.clone_from(target);
                    applied.clone_from(target);
                }
            }
            if let Some(index) = self.unreadable_env_after_write.take() {
                self.unreadable_env = Some(index);
            }
        }
        Ok(())
    }
}

#[test]
fn rollback_removes_the_manual_flag_without_undoing_external_wpad() {
    let dir = tempdir().unwrap();
    let mut app = App::open(dir.path()).unwrap();
    app.save_profile(None, profile("Local", "localhost", "8080"))
        .unwrap();
    let mut windows = FakeWindows {
        current: Settings {
            flags: 1,
            ..Settings::default()
        },
        failures: 1,
        external_wpad_on_failure: true,
        ..FakeWindows::default()
    };

    assert!(app.apply(0, Scope::Both, &mut windows).is_err());
    assert_eq!(windows.current.flags, 9);
    assert!(windows.current.server.is_empty());
    assert!(!app.needs_recovery());
}

#[test]
fn switching_manual_proxy_preserves_a_pac_only_connection_mode() {
    let dir = tempdir().unwrap();
    let mut app = App::open(dir.path()).unwrap();
    app.save_profile(None, profile("Local", "localhost", "8080"))
        .unwrap();
    let mut windows = FakeWindows {
        current: Settings {
            flags: 4,
            ..Settings::default()
        },
        ..FakeWindows::default()
    };

    app.apply(0, Scope::System, &mut windows).unwrap();
    assert_eq!(windows.current.flags, 6);
    app.reset_scope(Scope::System, &mut windows).unwrap();
    assert_eq!(windows.current.flags, 4);
}

#[test]
fn rollback_restores_readable_variables_when_another_value_becomes_unreadable() {
    for (unreadable, expected_pending) in [(0, true), (2, false)] {
        let dir = tempdir().unwrap();
        let mut app = App::open(dir.path()).unwrap();
        app.save_profile(None, profile("Local", "localhost", "8080"))
            .unwrap();
        let original = [
            Some(EnvValue::string("http://old.test:3128")),
            Some(EnvValue::string("http://old.test:3129")),
            Some(EnvValue::string(".example.test,localhost")),
        ];
        let mut windows = FakeWindows {
            current: Settings {
                env: original.clone(),
                ..Settings::default()
            },
            unreadable_env_after_write: Some(unreadable),
            ..FakeWindows::default()
        };

        assert!(app.apply(0, Scope::Environment, &mut windows).is_err());
        if unreadable == 0 {
            assert_eq!(
                windows.current.env[0],
                Some(EnvValue::string("http://localhost:8080"))
            );
        } else {
            assert_eq!(windows.current.env[0], original[0]);
        }
        assert_eq!(windows.current.env[1..], original[1..]);
        assert_eq!(app.needs_recovery_for(Scope::Environment), expected_pending);
    }
}

#[test]
fn acknowledging_interrupted_settings_does_not_clear_the_existing_proxy() {
    let dir = tempdir().unwrap();
    let mut app = App::open(dir.path()).unwrap();
    app.save_profile(None, profile("Local", "localhost", "8080"))
        .unwrap();
    let original = Settings {
        flags: 3,
        server: "old.test:3128".into(),
        env: [Some(EnvValue::string("http://old.test:3128")), None, None],
        ..Settings::default()
    };
    let mut windows = FakeWindows {
        current: original.clone(),
        interrupt_before_environment: true,
        ..FakeWindows::default()
    };
    let interrupted = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        app.apply(0, Scope::Both, &mut windows).unwrap();
    }));
    assert!(interrupted.is_err());
    drop(app);
    assert_eq!(windows.current.server, "localhost:8080");
    assert_eq!(windows.current.env, original.env);

    let mut app = App::open(dir.path()).unwrap();
    assert!(app.needs_recovery_for(Scope::Both));
    app.acknowledge_recovery().unwrap();
    drop(app);
    let app = App::open(dir.path()).unwrap();
    assert!(!app.needs_recovery());
    assert_eq!(windows.current.server, "localhost:8080");
    assert_eq!(windows.current.env, original.env);
}

fn profile(name: &str, host: &str, port: &str) -> Profile {
    Profile::parse(
        name,
        host,
        port,
        "*.example.test; <local>",
        ".example.test, localhost",
    )
    .unwrap()
}

#[test]
fn validates_endpoints_and_keeps_bypass_formats_separate() {
    let p = profile(" IPv6 ", "::1", "8080");
    assert_eq!(p.name, "IPv6");
    assert_eq!(p.endpoint(), "[::1]:8080");
    assert_eq!(p.windows_bypass, "*.example.test;<local>");
    assert_eq!(p.no_proxy, ".example.test,localhost");

    for (host, port) in [
        ("http://localhost", "80"),
        ("name;proxy", "80"),
        ("proxy:80", "80"),
        ("user@proxy", "80"),
        ("bad host", "80"),
        ("localhost", "0"),
        ("localhost", "65536"),
    ] {
        assert!(Profile::parse("Proxy", host, port, "", "").is_err());
    }
    assert!(Profile::parse("Proxy", "localhost", "80", "", "http://example.test").is_err());
}

#[test]
fn profiles_persist_and_reset_disables_proxy_after_restart() {
    let dir = tempdir().unwrap();
    let original = Settings {
        flags: 9,
        server: "previous:3128".into(),
        bypass: "<local>".into(),
        env: [
            Some(EnvValue {
                expandable: true,
                bytes: vec![37, 0, 0, 0],
            }),
            None,
            Some(EnvValue::string("old")),
        ],
    };
    let mut windows = FakeWindows {
        current: original.clone(),
        ..FakeWindows::default()
    };
    {
        let mut app = App::open(dir.path()).unwrap();
        assert!(App::open(dir.path()).is_err());
        app.save_profile(None, profile("First", "localhost", "8080"))
            .unwrap();
        app.save_profile(None, profile("Second", "proxy.test", "8888"))
            .unwrap();
        app.save_profile(Some(0), profile("Updated", "::1", "9000"))
            .unwrap();
        app.apply(0, Scope::Both, &mut windows).unwrap();
        assert_eq!(windows.current.server, "[::1]:9000");
        assert_eq!(windows.current.flags, 11);
        app.apply(1, Scope::Both, &mut windows).unwrap();
        assert_eq!(
            windows.current.env,
            [
                Some(EnvValue::string("http://proxy.test:8888")),
                Some(EnvValue::string("http://proxy.test:8888")),
                Some(EnvValue::string(".example.test,localhost")),
            ]
        );
        app.delete_profile(1).unwrap();
        assert_eq!(windows.current.server, "proxy.test:8888");
    }
    let mut app = App::open(dir.path()).unwrap();
    assert_eq!(app.profiles()[0].name, "Updated");
    let before_reset = windows.current.clone();
    app.reset(&mut windows).unwrap();
    assert_eq!(
        windows.current,
        Settings {
            flags: 9,
            env: [None, None, before_reset.env[2].clone()],
            ..before_reset
        }
    );
    assert_eq!(app.profiles().len(), 1);
}

#[test]
fn failed_switch_rolls_back_to_the_preceding_state() {
    let dir = tempdir().unwrap();
    let mut app = App::open(dir.path()).unwrap();
    let mut windows = FakeWindows::default();
    app.save_profile(None, profile("First", "localhost", "8080"))
        .unwrap();
    app.save_profile(None, profile("Second", "localhost", "8888"))
        .unwrap();
    app.apply(0, Scope::Both, &mut windows).unwrap();
    let first = windows.current.clone();
    windows.failures = 1;
    assert!(app.apply(1, Scope::Both, &mut windows).is_err());
    assert_eq!(windows.current, first);
    assert!(!app.needs_recovery());
}

#[test]
fn unsuccessful_rollback_requires_reset_across_restarts() {
    let dir = tempdir().unwrap();
    let mut windows = FakeWindows {
        failures: 2,
        ..Default::default()
    };
    let mut app = App::open(dir.path()).unwrap();
    app.save_profile(None, profile("First", "localhost", "8080"))
        .unwrap();
    assert!(app.apply(0, Scope::Both, &mut windows).is_err());
    drop(app);
    let mut app = App::open(dir.path()).unwrap();
    assert!(app.needs_recovery());
    assert!(app.apply(0, Scope::Both, &mut windows).is_err());
    app.reset(&mut windows).unwrap();
    assert_eq!(windows.current, Settings::default());
    assert!(!app.needs_recovery());
}

#[test]
fn reset_preserves_changes_to_automatic_proxy_flags() {
    let dir = tempdir().unwrap();
    let mut app = App::open(dir.path()).unwrap();
    let mut windows = FakeWindows {
        current: Settings {
            flags: 1,
            ..Default::default()
        },
        ..Default::default()
    };
    app.save_profile(None, profile("Local", "localhost", "8080"))
        .unwrap();
    app.apply(0, Scope::Both, &mut windows).unwrap();
    // Windows Settings enables auto-detection independently of this application.
    windows.current.flags |= 8;
    app.reset(&mut windows).unwrap();
    assert_eq!(windows.current.flags, 9);
}

#[test]
fn successful_api_call_requires_matching_readback() {
    let dir = tempdir().unwrap();
    let mut app = App::open(dir.path()).unwrap();
    let mut windows = FakeWindows {
        ignore_writes: true,
        ..Default::default()
    };
    app.save_profile(None, profile("Local", "localhost", "8080"))
        .unwrap();
    assert!(app.apply(0, Scope::Both, &mut windows).is_err());
    assert!(!app.needs_recovery());
}

#[test]
fn editing_a_saved_profile_replaces_it_without_switching() {
    let dir = tempdir().unwrap();
    let mut app = App::open(dir.path()).unwrap();
    app.save_profile(None, profile("Local", "localhost", "8080"))
        .unwrap();
    app.save_profile(Some(0), profile("Alternate", "127.0.0.1", "8888"))
        .unwrap();
    drop(app);

    let app = App::open(dir.path()).unwrap();
    assert_eq!(app.profiles().len(), 1);
    assert_eq!(app.profiles()[0].name, "Alternate");
    assert_eq!(app.profiles()[0].endpoint(), "127.0.0.1:8888");
}

#[test]
fn moving_profiles_preserves_their_values_and_persists_the_order() {
    let dir = tempdir().unwrap();
    let mut app = App::open(dir.path()).unwrap();
    for (name, port) in [("First", "8080"), ("Second", "8081"), ("Third", "8082")] {
        app.save_profile(None, profile(name, "localhost", port))
            .unwrap();
    }

    app.move_profile(0, 2).unwrap();
    assert_eq!(app.profiles()[2].name, "First");
    app.move_profile(1, 0).unwrap();
    assert!(app.move_profile(0, 3).is_err());
    assert!(app.move_profile(3, 0).is_err());
    drop(app);

    let app = App::open(dir.path()).unwrap();
    let profiles: Vec<_> = app
        .profiles()
        .iter()
        .map(|p| (p.name.as_str(), p.port))
        .collect();
    assert_eq!(
        profiles,
        [("Third", 8082), ("Second", 8081), ("First", 8080)]
    );
}

#[test]
fn failed_profile_move_leaves_the_previous_order_in_memory() {
    let dir = tempdir().unwrap();
    let mut app = App::open(dir.path()).unwrap();
    app.save_profile(None, profile("First", "localhost", "8080"))
        .unwrap();
    app.save_profile(None, profile("Second", "localhost", "8081"))
        .unwrap();
    let state_path = dir.path().join("state.json");
    std::fs::rename(&state_path, dir.path().join("backup.json")).unwrap();
    std::fs::create_dir(state_path).unwrap();

    app.move_profile(0, 0).unwrap();
    assert!(app.move_profile(0, 1).is_err());
    assert_eq!(app.profiles()[0].name, "First");
    assert_eq!(app.profiles()[1].name, "Second");
}

#[test]
fn duplicate_profile_preserves_values_and_leaves_the_applied_profile_unchanged() {
    let dir = tempdir().unwrap();
    let mut app = App::open(dir.path()).unwrap();
    let mut windows = FakeWindows::default();
    app.save_profile(None, profile("Local", "localhost", "8080"))
        .unwrap();
    app.save_profile(None, profile("local（副本）", "localhost", "8888"))
        .unwrap();
    app.apply(0, Scope::Both, &mut windows).unwrap();
    let applied = windows.current.clone();

    let copy = app.duplicate_profile(0).unwrap();
    assert_eq!(copy, 2);
    assert_eq!(windows.current, applied);
    assert!(app.duplicate_profile(99).is_err());
    drop(app);

    let app = App::open(dir.path()).unwrap();
    let original = &app.profiles()[0];
    let duplicate = &app.profiles()[copy];
    assert_eq!(duplicate.name, "Local（副本 2）");
    assert_eq!(duplicate.endpoint(), original.endpoint());
    assert_eq!(duplicate.windows_bypass, original.windows_bypass);
    assert_eq!(duplicate.no_proxy, original.no_proxy);
}

#[test]
fn duplicate_profile_keeps_unicode_names_within_the_length_limit() {
    let dir = tempdir().unwrap();
    let mut app = App::open(dir.path()).unwrap();
    let name = "代理".repeat(40);
    app.save_profile(None, profile(&name, "localhost", "8080"))
        .unwrap();

    let copy = app.duplicate_profile(0).unwrap();

    assert_eq!(
        app.profiles()[copy].name,
        format!("{}（副本）", "代理".repeat(38))
    );
    assert_eq!(app.profiles()[0].name, name);
}

#[test]
fn targets_can_use_different_profiles() {
    let dir = tempdir().unwrap();
    let mut app = App::open(dir.path()).unwrap();
    let mut windows = FakeWindows::default();
    app.save_profile(None, profile("System", "localhost", "8080"))
        .unwrap();
    app.save_profile(None, profile("Environment", "localhost", "8888"))
        .unwrap();

    app.apply(0, Scope::System, &mut windows).unwrap();
    assert_eq!(windows.current.env, [None, None, None]);
    windows.current.env[0] = Some(EnvValue::string("http://existing:3128"));
    app.apply(1, Scope::Environment, &mut windows).unwrap();
    assert_eq!(windows.current.server, "localhost:8080");
    assert_eq!(
        windows.current.env[0],
        Some(EnvValue::string("http://localhost:8888"))
    );
}

#[test]
fn environment_only_apply_never_accesses_system_proxy() {
    let dir = tempdir().unwrap();
    let mut app = App::open(dir.path()).unwrap();
    let mut windows = FakeWindows {
        only_scope: Some(Scope::Environment),
        ..Default::default()
    };
    app.save_profile(None, profile("Local", "localhost", "8080"))
        .unwrap();
    app.apply(0, Scope::Environment, &mut windows).unwrap();
    assert_eq!(
        windows.current.env[0],
        Some(EnvValue::string("http://localhost:8080"))
    );
}

#[test]
fn system_only_rollback_never_accesses_environment() {
    let dir = tempdir().unwrap();
    let mut app = App::open(dir.path()).unwrap();
    let mut windows = FakeWindows {
        only_scope: Some(Scope::System),
        ..Default::default()
    };
    app.save_profile(None, profile("Local", "localhost", "8080"))
        .unwrap();
    app.apply(0, Scope::System, &mut windows).unwrap();
    windows.current.env[0] = Some(EnvValue::string("external"));
    windows.current.server = "external:80".into();
    windows.failures = 1;
    assert!(app.apply(0, Scope::System, &mut windows).is_err());
    assert_eq!(windows.current.server, "external:80");
    assert_eq!(windows.current.env[0], Some(EnvValue::string("external")));
}

#[test]
fn reads_legacy_state_and_resets_without_applying_its_old_backup() {
    let dir = tempdir().unwrap();
    let saved = serde_json::json!({
        "profiles": [],
        "active": "Old profile",
        "baseline": {"flags": 3, "server": "old:8888", "bypass": "", "env": [null, null, null]},
        "pending": false
    });
    std::fs::write(dir.path().join("state.json"), saved.to_string()).unwrap();
    let mut app = App::open(dir.path()).unwrap();
    let mut windows = FakeWindows {
        only_scope: Some(Scope::Both),
        ..Default::default()
    };
    app.reset(&mut windows).unwrap();
    assert_eq!(windows.current, Settings::default());
}

#[test]
fn reset_disables_manual_proxy_and_clears_http_variables_without_an_application_record() {
    let dir = tempdir().unwrap();
    let mut app = App::open(dir.path()).unwrap();
    let original = Settings {
        flags: 15,
        server: "proxy.test:8080".into(),
        bypass: "<local>".into(),
        env: [
            Some(EnvValue::string("http://proxy.test:8080")),
            Some(EnvValue::string("http://proxy.test:8080")),
            Some(EnvValue::string("localhost")),
        ],
    };
    let mut windows = FakeWindows {
        current: original.clone(),
        ..Default::default()
    };

    app.reset(&mut windows).unwrap();
    assert_eq!(
        windows.current,
        Settings {
            flags: 13,
            env: [None, None, original.env[2].clone()],
            ..original
        }
    );
    let reset = windows.current.clone();
    app.reset(&mut windows).unwrap();
    assert_eq!(windows.current, reset);
}

#[test]
fn reset_failure_rolls_back_and_can_be_retried() {
    let dir = tempdir().unwrap();
    let mut app = App::open(dir.path()).unwrap();
    app.save_profile(None, profile("Local", "localhost", "7890"))
        .unwrap();
    let mut windows = FakeWindows::default();
    app.apply(0, Scope::Both, &mut windows).unwrap();
    let before = windows.current.clone();

    windows.failures = 1;
    assert!(app.reset(&mut windows).is_err());
    assert_eq!(windows.current, before);
    assert!(!app.needs_recovery());

    app.reset(&mut windows).unwrap();
    assert_eq!(windows.current.env, [None, None, before.env[2].clone()]);
}

#[test]
fn header_shows_validated_addresses_even_when_multiple_profiles_match() {
    let dir = tempdir().unwrap();
    let mut app = App::open(dir.path()).unwrap();
    let mut windows = FakeWindows::default();
    let overview = |app: &App, windows: &FakeWindows| {
        app.current_status_details(windows)
            .map(|scope| match scope.port {
                Some(port) => format!("{}:{port}", scope.overview),
                None => scope.overview,
            })
    };
    assert_eq!(overview(&app, &windows), ["已关闭", "未设置"]);
    windows.current.flags = 9;
    assert_eq!(overview(&app, &windows), ["自动代理", "未设置"]);
    app.save_profile(None, profile("A", "::1", "7890")).unwrap();
    app.apply(0, Scope::Both, &mut windows).unwrap();
    assert_eq!(overview(&app, &windows), ["[::1]:7890", "[::1]:7890"]);
    app.save_profile(None, profile("B", "example.test", "8080"))
        .unwrap();
    app.apply(1, Scope::Environment, &mut windows).unwrap();
    assert_eq!(
        overview(&app, &windows),
        ["[::1]:7890", "example.test:8080"]
    );
    app.duplicate_profile(0).unwrap();
    windows.current.env[1] = None;
    assert_eq!(overview(&app, &windows), ["[::1]:7890", "未匹配"]);
    windows.unreadable = Some(Scope::Environment);
    assert_eq!(overview(&app, &windows), ["[::1]:7890", "读取失败"]);
}

#[test]
fn header_never_echoes_credentials_from_an_invalid_legacy_profile() {
    let dir = tempdir().unwrap();
    let mut legacy = profile("Old", "localhost", "8080");
    legacy.host = "user:secret@example.test".into();
    let mut windows = FakeWindows::default();
    windows.current.flags = 2;
    windows.current.server = legacy.endpoint();
    windows.current.bypass = legacy.windows_bypass.clone();
    for count in [1, 2] {
        let state = serde_json::json!({ "profiles": vec![legacy.clone(); count] });
        std::fs::write(dir.path().join("state.json"), state.to_string()).unwrap();
        let app = App::open(dir.path()).unwrap();
        let [system, _] = app.current_status_details(&windows);
        assert_eq!(system.overview, "地址不可用");
        assert_eq!(system.port, None);
        assert!(!system.text.contains("secret"));
    }
}

#[test]
fn status_indices_follow_live_scopes_through_reordering_and_external_changes() {
    let dir = tempdir().unwrap();
    let mut app = App::open(dir.path()).unwrap();
    let mut windows = FakeWindows::default();
    app.save_profile(None, profile("Local", "localhost", "8080"))
        .unwrap();
    app.save_profile(None, profile("Office", "localhost", "8888"))
        .unwrap();
    let indices = |app: &App, windows: &FakeWindows| {
        app.current_status_details(windows)
            .map(|status| status.profile_index)
    };
    assert_eq!(indices(&app, &windows), [None, None]);
    let [system, environment] = app.current_status_details(&windows);
    assert!(!system.shares_matches_with(&environment));
    app.apply(0, Scope::Both, &mut windows).unwrap();
    assert_eq!(indices(&app, &windows), [Some(0), Some(0)]);
    let [system, environment] = app.current_status_details(&windows);
    assert!(system.shares_matches_with(&environment));

    app.apply(1, Scope::Environment, &mut windows).unwrap();
    windows.current.flags |= 8;
    let [system, environment] = app.current_status_details(&windows);
    assert_eq!(system.text, "Local，自动代理已启用");
    assert_eq!(environment.text, "Office");
    assert!(!system.shares_matches_with(&environment));
    assert_eq!(
        [system.profile_index, environment.profile_index],
        [Some(0), Some(1)]
    );
    app.move_profile(1, 0).unwrap();
    assert_eq!(indices(&app, &windows), [Some(1), Some(0)]);

    windows.unreadable = Some(Scope::System);
    assert_eq!(indices(&app, &windows), [None, Some(0)]);
    windows.unreadable = Some(Scope::Environment);
    assert_eq!(indices(&app, &windows), [Some(1), None]);
    windows.unreadable = None;
    windows.current.bypass.clear();
    windows.current.env[2] = None;
    assert_eq!(indices(&app, &windows), [None, None]);
}

#[test]
fn multiple_matches_show_the_endpoint_and_count_for_each_scope() {
    let dir = tempdir().unwrap();
    let mut app = App::open(dir.path()).unwrap();
    let mut windows = FakeWindows::default();
    app.save_profile(None, profile("Local", "localhost", "8080"))
        .unwrap();
    app.apply(0, Scope::Both, &mut windows).unwrap();
    let mut other = profile("Other", "localhost", "8080");
    other.no_proxy.clear();
    app.save_profile(None, other).unwrap();
    let [system, environment] = app.current_status_details(&windows);
    assert_eq!(system.text, "localhost:8080（匹配 2 项）");
    assert_eq!(system.profile_indices, [0, 1]);
    assert_eq!(environment.profile_indices, [0]);
    assert_eq!(system.profile_index, None);
    assert_eq!(environment.profile_index, Some(0));

    let mut other = profile("Other", "localhost", "8080");
    other.windows_bypass.clear();
    app.save_profile(Some(1), other).unwrap();
    let [system, environment] = app.current_status_details(&windows);
    assert_eq!(system.profile_index, Some(0));
    assert_eq!(environment.profile_index, None);
    assert_eq!(environment.text, "localhost:8080（匹配 2 项）");

    app.duplicate_profile(0).unwrap();
    windows.current.flags |= 8;
    let [system, environment] = app.current_status_details(&windows);
    assert_eq!(system.text, "localhost:8080（匹配 2 项），自动代理已启用");
    assert_eq!(environment.text, "localhost:8080（匹配 3 项）");
    assert_eq!(system.profile_indices, [0, 2]);
    assert_eq!(environment.profile_indices, [0, 1, 2]);
    assert!(!system.shares_matches_with(&environment));

    app.move_profile(1, 0).unwrap();
    let [system, environment] = app.current_status_details(&windows);
    assert_eq!(system.profile_indices, [1, 2]);
    assert_eq!(environment.profile_indices, [0, 1, 2]);
    app.delete_profile(0).unwrap();
    let [system, environment] = app.current_status_details(&windows);
    assert!(system.shares_matches_with(&environment));
    windows.unreadable = Some(Scope::System);
    let [system, environment] = app.current_status_details(&windows);
    assert!(system.profile_indices.is_empty());
    assert_eq!(environment.profile_indices, [0, 1]);
    assert!(!system.shares_matches_with(&environment));
}

#[test]
fn current_status_reflects_external_changes_even_after_an_application() {
    let dir = tempdir().unwrap();
    let mut app = App::open(dir.path()).unwrap();
    let mut windows = FakeWindows::default();
    app.save_profile(None, profile("Local", "localhost", "8080"))
        .unwrap();
    assert_eq!(
        app.current_status(&windows),
        ["手动代理已关闭", "未设置 HTTP(S)_PROXY"]
    );
    app.apply(0, Scope::Both, &mut windows).unwrap();
    assert_eq!(app.current_status(&windows), ["Local", "Local"]);

    windows.current.bypass = "external.test".into();
    windows.current.env[1] = None;
    assert_eq!(
        app.current_status(&windows),
        ["已开启，未匹配配置", "仅设置 HTTP_PROXY，未匹配配置"]
    );

    windows.current.flags = 9;
    windows.current.env[0] = None;
    assert_eq!(
        app.current_status(&windows),
        [
            "手动代理已关闭，自动代理已启用",
            "未设置 HTTP(S)_PROXY，仅设置 NO_PROXY"
        ]
    );
}

#[test]
fn current_status_keeps_the_readable_scope_when_the_other_fails() {
    let dir = tempdir().unwrap();
    let app = App::open(dir.path()).unwrap();
    let windows = FakeWindows {
        unreadable: Some(Scope::System),
        current: Settings {
            env: [
                None,
                Some(EnvValue::string("http://external.test:8080")),
                None,
            ],
            ..Default::default()
        },
        ..Default::default()
    };
    assert_eq!(
        app.current_status(&windows),
        ["读取失败", "仅设置 HTTPS_PROXY，未匹配配置"]
    );
}

#[test]
fn environment_can_be_reset_when_system_policy_blocks_lan_settings() {
    let dir = tempdir().unwrap();
    let mut app = App::open(dir.path()).unwrap();
    let mut windows = FakeWindows {
        only_scope: Some(Scope::Environment),
        ..Default::default()
    };
    app.save_profile(None, profile("Local", "localhost", "8080"))
        .unwrap();
    app.apply(0, Scope::Environment, &mut windows).unwrap();
    let no_proxy = windows.current.env[2].clone();
    app.reset_scope(Scope::Environment, &mut windows).unwrap();
    assert_eq!(windows.current.env, [None, None, no_proxy]);
}

#[test]
fn scoped_reset_clears_only_the_corresponding_legacy_recovery_scope() {
    let dir = tempdir().unwrap();
    std::fs::write(
        dir.path().join("state.json"),
        r#"{"profiles":[],"active":"Retired","pending":true}"#,
    )
    .unwrap();
    let mut app = App::open(dir.path()).unwrap();
    let mut windows = FakeWindows::default();
    assert!(app.needs_recovery_for(Scope::Both));
    app.reset_scope(Scope::Environment, &mut windows).unwrap();
    drop(app);

    let mut app = App::open(dir.path()).unwrap();
    assert!(app.needs_recovery_for(Scope::System));
    assert!(!app.needs_recovery_for(Scope::Environment));
    app.save_profile(None, profile("Local", "localhost", "8080"))
        .unwrap();
    app.apply(0, Scope::Environment, &mut windows).unwrap();
    assert!(app.apply(0, Scope::System, &mut windows).is_err());
    app.reset_scope(Scope::System, &mut windows).unwrap();
    assert!(!app.needs_recovery());
    assert!(windows.current.env[0].is_some());

    let saved = std::fs::read_to_string(dir.path().join("state.json")).unwrap();
    assert!(!saved.contains("active"));
    assert!(!saved.contains("Retired"));
}

#[test]
fn rollback_preserves_an_external_write_to_an_untouched_variable() {
    let dir = tempdir().unwrap();
    let mut app = App::open(dir.path()).unwrap();
    let mut windows = FakeWindows {
        external_http_on_write: true,
        fail_before_environment: true,
        ..Default::default()
    };
    app.save_profile(None, profile("Local", "localhost", "8080"))
        .unwrap();

    assert!(app.apply(0, Scope::Both, &mut windows).is_err());
    assert_eq!(
        windows.current.env[0],
        Some(EnvValue::string("http://external.test:3128"))
    );
    assert!(!app.needs_recovery());
}

#[test]
fn rollback_preserves_an_external_replacement_of_a_written_field() {
    let dir = tempdir().unwrap();
    let mut app = App::open(dir.path()).unwrap();
    let mut windows = FakeWindows {
        current: Settings {
            flags: 1,
            server: "previous.test:3128".into(),
            ..Default::default()
        },
        failures: 1,
        external_server_on_failure: true,
        ..Default::default()
    };
    app.save_profile(None, profile("Local", "localhost", "8080"))
        .unwrap();

    assert!(app.apply(0, Scope::Both, &mut windows).is_err());
    assert_eq!(windows.current.server, "external.test:3128");
    assert_eq!(windows.current.flags, 1);
    assert!(windows.current.bypass.is_empty());
    assert!(!app.needs_recovery());
}

#[test]
fn applying_an_already_matching_profile_checks_every_selected_value() {
    let dir = tempdir().unwrap();
    let mut app = App::open(dir.path()).unwrap();
    let mut windows = FakeWindows::default();
    app.save_profile(None, profile("Local", "localhost", "8080"))
        .unwrap();
    app.apply(0, Scope::Environment, &mut windows).unwrap();

    windows.external_http_on_write = true;
    assert!(app.apply(0, Scope::Environment, &mut windows).is_err());
    assert_eq!(
        windows.current.env[0],
        Some(EnvValue::string("http://external.test:3128"))
    );
}

#[test]
fn environment_status_matches_equivalent_literal_registry_strings() {
    let dir = tempdir().unwrap();
    let mut app = App::open(dir.path()).unwrap();
    let mut windows = FakeWindows::default();
    app.save_profile(None, profile("Local", "localhost", "8080"))
        .unwrap();
    app.apply(0, Scope::Environment, &mut windows).unwrap();

    let http = windows.current.env[0].as_mut().unwrap();
    http.expandable = true;
    http.bytes.truncate(http.bytes.len() - 2);
    assert_eq!(app.current_status(&windows)[1], "Local");
}
