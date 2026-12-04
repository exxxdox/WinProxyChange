use std::io;

use tempfile::tempdir;
use win_proxy_change::{App, Backend, EnvValue, Profile, Scope, Settings};

#[derive(Default)]
struct FakeWindows {
    current: Settings,
    failures: usize,
    ignore_writes: bool,
    only_scope: Option<Scope>,
    unreadable: Option<Scope>,
}

impl Backend for FakeWindows {
    fn read(&self, scope: Scope) -> io::Result<Settings> {
        if self.unreadable == Some(scope) {
            return Err(io::Error::other("read unavailable"));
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

    fn write(&mut self, scope: Scope, before: &Settings, settings: &Settings) -> io::Result<()> {
        assert!(self.only_scope.is_none_or(|expected| expected == scope));
        if self.ignore_writes {
            return Ok(());
        }
        if scope.includes_system() {
            if before.flags != settings.flags {
                self.current.flags = settings.flags;
            }
            if before.server != settings.server {
                self.current.server.clone_from(&settings.server);
            }
            if before.bypass != settings.bypass {
                self.current.bypass.clone_from(&settings.bypass);
            }
        }
        if self.failures > 0 {
            self.failures -= 1;
            return Err(io::Error::other("environment write failed"));
        }
        if scope.includes_environment() {
            for ((current, old), target) in self
                .current
                .env
                .iter_mut()
                .zip(&before.env)
                .zip(&settings.env)
            {
                if old != target {
                    current.clone_from(target);
                }
            }
        }
        Ok(())
    }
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
        assert_eq!(app.active_system(), Some("Second"));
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
    assert_eq!(app.active_system(), Some("First"));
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
    assert_eq!(app.active_system(), None);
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
    assert_eq!(app.active_system(), None);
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
    assert_eq!(app.active_system(), Some("Local"));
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
    assert_eq!(app.active_system(), Some("System"));
    assert_eq!(app.active_environment(), Some("Environment"));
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
    assert_eq!(app.active_system(), Some("Old profile"));
    assert_eq!(app.active_environment(), Some("Old profile"));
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
    assert_eq!(app.active_system(), Some("Local"));

    app.reset(&mut windows).unwrap();
    assert_eq!(app.active_system(), None);
    assert_eq!(app.active_environment(), None);
    assert_eq!(windows.current.env, [None, None, before.env[2].clone()]);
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
