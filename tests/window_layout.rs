#![cfg(windows)]

use std::{cell::Cell, rc::Rc, time::Duration};

use slint::platform::software_renderer::{MinimalSoftwareWindow, RepaintBufferType};
use slint::platform::{Key, Platform, PointerEventButton, WindowAdapter, WindowEvent};
use slint::{ComponentHandle, LogicalPosition, LogicalSize, Model, StandardListViewItem, VecModel};

slint::include_modules!();

// Default-height sidebar geometry shared by the click and drag tests.
const FIRST_ROW_Y: f32 = 254.0;
const ROW_HEIGHT: f32 = 44.0;

struct LayoutPlatform(Rc<MinimalSoftwareWindow>, Rc<Cell<Duration>>);

impl Platform for LayoutPlatform {
    fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, slint::PlatformError> {
        Ok(self.0.clone())
    }

    fn duration_since_start(&self) -> Duration {
        self.1.get()
    }
}

fn test_window() -> (ProxyWindow, Rc<MinimalSoftwareWindow>) {
    window_with_clock(Rc::default())
}

fn window_with_clock(clock: Rc<Cell<Duration>>) -> (ProxyWindow, Rc<MinimalSoftwareWindow>) {
    let adapter = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    slint::platform::set_platform(Box::new(LayoutPlatform(adapter.clone(), clock))).unwrap();
    let ui = ProxyWindow::new().unwrap();
    ui.show().unwrap();
    (ui, adapter)
}

fn press_key(ui: &ProxyWindow, key: Key) {
    ui.window()
        .dispatch_event(WindowEvent::KeyPressed { text: key.into() });
    ui.window()
        .dispatch_event(WindowEvent::KeyReleased { text: key.into() });
}

fn shortcut(ui: &ProxyWindow, letter: &str) {
    ui.window().dispatch_event(WindowEvent::KeyPressed {
        text: Key::Control.into(),
    });
    ui.window().dispatch_event(WindowEvent::KeyPressed {
        text: letter.into(),
    });
    ui.window().dispatch_event(WindowEvent::KeyReleased {
        text: letter.into(),
    });
    ui.window().dispatch_event(WindowEvent::KeyReleased {
        text: Key::Control.into(),
    });
}

#[test]
fn shortcuts_respect_unsaved_edits_and_focus_the_new_profile() {
    let (ui, adapter) = test_window();
    adapter.set_size(LogicalSize::new(760.0, 560.0));
    ui.set_ready(true);
    ui.set_profiles(Rc::new(VecModel::from(vec![StandardListViewItem::from("Office")])).into());
    ui.set_selected(0);
    let saves = Rc::new(Cell::new(0));
    let saved = saves.clone();
    ui.on_save_profile(move || saved.set(saved.get() + 1));
    let weak = ui.as_weak();
    ui.on_select_profile(move |index| weak.unwrap().set_selected(index));

    shortcut(&ui, "s");
    assert_eq!(saves.get(), 0);
    ui.set_dirty(true);
    shortcut(&ui, "n");
    assert_eq!(ui.get_selected(), 0);
    shortcut(&ui, "s");
    assert_eq!(saves.get(), 1);
    ui.set_dirty(false);
    shortcut(&ui, "n");
    assert_eq!(ui.get_selected(), -1);
    ui.window()
        .dispatch_event(WindowEvent::KeyPressed { text: "A".into() });
    assert_eq!(ui.get_profile_name(), "A");
    assert!(ui.get_dirty());
    shortcut(&ui, "s");
    assert_eq!(saves.get(), 2);
    assert_eq!(ui.get_profile_name(), "A");
}

#[test]
fn double_click_applies_the_clicked_profile_once_and_obeys_both_scope_guards() {
    let (ui, adapter) = test_window();
    adapter.set_size(LogicalSize::new(760.0, 704.0));
    ui.set_ready(true);
    ui.set_profiles(
        Rc::new(VecModel::from(
            ["Office", "Home"].map(StandardListViewItem::from).to_vec(),
        ))
        .into(),
    );
    ui.set_selected(1);
    let weak = ui.as_weak();
    ui.on_select_profile(move |index| weak.unwrap().set_selected(index));
    let applications = Rc::new(Cell::new(0));
    let calls = applications.clone();
    let weak = ui.as_weak();
    ui.on_apply_profile(move |scope| {
        assert_eq!(scope, ApplyScope::Both);
        assert_eq!(weak.unwrap().get_selected(), 0);
        calls.set(calls.get() + 1);
    });
    ui.window().take_snapshot().unwrap();
    let pick = || click(&ui, 100.0, FIRST_ROW_Y);
    pick();
    assert_eq!(ui.get_selected(), 0);
    assert_eq!(applications.get(), 0);
    pick();
    assert_eq!(applications.get(), 1);
    for guard in [
        ProxyWindow::set_system_needs_recovery as fn(&ProxyWindow, bool),
        ProxyWindow::set_environment_needs_recovery,
        ProxyWindow::set_notifying,
        ProxyWindow::set_dirty,
    ] {
        guard(&ui, true);
        pick();
        pick();
        guard(&ui, false);
        assert_eq!(applications.get(), 1);
    }
    // A blocked click cannot arm the next single click as a simultaneous apply.
    ui.set_notifying(true);
    click(&ui, 70.0, FIRST_ROW_Y);
    ui.set_notifying(false);
    click(&ui, 70.0, FIRST_ROW_Y);
    assert_eq!(applications.get(), 1);
}

#[test]
fn profile_badges_follow_live_scopes_independently_of_selection() {
    let (ui, adapter) = test_window();
    adapter.set_size(LogicalSize::new(760.0, 704.0));
    ui.set_ready(true);
    ui.set_profiles(
        Rc::new(VecModel::from_iter(
            ["A", "B", "C"].map(StandardListViewItem::from),
        ))
        .into(),
    );
    ui.set_selected(2);
    let badges = |index: usize| {
        let image = ui.window().take_snapshot().unwrap();
        let center = FIRST_ROW_Y as usize + index * ROW_HEIGHT as usize;
        // Sample the badge fills away from the label, grip and selection highlight.
        let contains = |rgb: [u8; 3]| {
            (center - 10..center + 10).any(|y| {
                (85..172).any(|x| {
                    let offset = (y * image.width() as usize + x) * 4;
                    image.as_bytes()[offset..offset + 3] == rgb
                })
            })
        };
        (contains([235, 241, 255]), contains([241, 235, 255]))
    };
    assert_eq!(badges(0), (false, false));
    ui.set_system_matches([true, false, false].as_slice().into());
    ui.set_environment_matches([false, true, false].as_slice().into());
    assert_eq!(badges(0), (true, false));
    assert_eq!(badges(1), (false, true));
    ui.set_system_matches([true, true, false].as_slice().into());
    ui.set_environment_matches([true, true, false].as_slice().into());
    assert_eq!(badges(0), (true, true));
    assert_eq!(badges(1), (true, true));
    ui.set_system_matches(Default::default());
    assert_eq!(badges(0), (false, true));
    assert_eq!(badges(1), (false, true));
    assert_eq!(ui.get_selected(), 2);
}

#[test]
fn profile_navigation_and_dragging_do_not_arm_double_clicks() {
    let (ui, adapter) = test_window();
    adapter.set_size(LogicalSize::new(760.0, 704.0));
    ui.set_ready(true);
    ui.set_profiles(
        Rc::new(VecModel::from_iter((0..20).map(|i| {
            StandardListViewItem::from(format!("Profile {i}").as_str())
        })))
        .into(),
    );
    ui.set_selected(0);
    let weak = ui.as_weak();
    ui.on_select_profile(move |index| weak.unwrap().set_selected(index));
    ui.on_apply_profile(|_| panic!("unexpected application while browsing"));
    ui.window().take_snapshot().unwrap();
    click(&ui, 90.0, FIRST_ROW_Y);
    press_key(&ui, Key::DownArrow);
    assert_eq!(ui.get_selected(), 1);
    press_key(&ui, Key::End);
    assert_eq!(ui.get_selected(), 19);
    press_key(&ui, Key::Home);
    assert_eq!(ui.get_selected(), 0);
    ui.window().take_snapshot().unwrap();
    // Two nearby clicks straddling a row boundary are two separate selections.
    click(&ui, 65.0, FIRST_ROW_Y + ROW_HEIGHT / 2.0 - 2.0);
    click(&ui, 65.0, FIRST_ROW_Y + ROW_HEIGHT / 2.0 + 2.0);
    assert_eq!(ui.get_selected(), 1);
    let position = LogicalPosition::new(115.0, FIRST_ROW_Y + ROW_HEIGHT);
    ui.window().dispatch_event(WindowEvent::PointerPressed {
        position,
        button: PointerEventButton::Left,
    });
    ui.window().dispatch_event(WindowEvent::PointerMoved {
        position: LogicalPosition::new(150.0, FIRST_ROW_Y + ROW_HEIGHT),
    });
    ui.window()
        .dispatch_event(WindowEvent::PointerMoved { position });
    ui.window().dispatch_event(WindowEvent::PointerReleased {
        position,
        button: PointerEventButton::Left,
    });
    click(&ui, 115.0, FIRST_ROW_Y + ROW_HEIGHT);
}

#[test]
fn dragging_the_divider_resizes_both_panels_and_preserves_the_draft() {
    let (ui, adapter) = test_window();
    adapter.set_size(LogicalSize::new(940.0, 704.0));
    ui.set_ready(true);
    ui.set_profile_name("Draft".into());
    ui.set_dirty(true);

    // Locate the gap between the panel borders just below the two titles.
    let divider = || {
        let image = ui.window().take_snapshot().unwrap();
        let stride = image.width() as usize * 4;
        let row = &image.as_bytes()[224 * stride..225 * stride];
        let canvas = &row[..4];
        let mut gap = (100..500).filter(|x| &row[x * 4..x * 4 + 4] == canvas);
        let left = gap.next().expect("panels are separated");
        assert_eq!(gap.next_back(), Some(left + 11));
        (left + 6) as f32
    };
    let position = |x| LogicalPosition::new(x, FIRST_ROW_Y);
    let press = |x| {
        ui.window().dispatch_event(WindowEvent::PointerPressed {
            position: position(x),
            button: PointerEventButton::Left,
        })
    };
    let drag = |x| {
        ui.window().dispatch_event(WindowEvent::PointerMoved {
            position: position(x),
        })
    };
    let release = |x| {
        ui.window().dispatch_event(WindowEvent::PointerReleased {
            position: position(x),
            button: PointerEventButton::Left,
        })
    };

    let start = divider();
    press(start + 3.0);
    drag(start + 43.0);
    assert_eq!(divider(), start + 40.0);
    drag(start + 123.0);
    release(start + 123.0);
    drag(start);
    assert_eq!(divider(), start + 120.0);

    // Resizing the window must leave room for all three connection fields.
    adapter.set_size(LogicalSize::new(760.0, 704.0));
    let limit = divider();
    assert!(limit > start && limit + 6.0 + 464.0 <= 740.0);
    press(limit);
    drag(730.0);
    assert_eq!(divider(), limit);
    drag(10.0);
    release(10.0);
    assert!((194.0..start).contains(&divider()));
    assert!(ui.get_dirty());
    assert_eq!(ui.get_profile_name(), "Draft");
}

#[test]
fn narrow_sidebar_keeps_badged_profiles_identifiable_and_new_reachable() {
    let (ui, adapter) = test_window();
    adapter.set_size(LogicalSize::new(760.0, 704.0));
    ui.set_ready(true);
    ui.set_selected(1);
    ui.set_system_matches([true].as_slice().into());
    ui.set_environment_matches([true].as_slice().into());
    let profiles = Rc::new(VecModel::from(vec![
        StandardListViewItem::from("办公网络");
        20
    ]));
    ui.set_profiles(profiles.clone().into());
    ui.window().take_snapshot().unwrap();
    ui.window().dispatch_event(WindowEvent::PointerPressed {
        position: LogicalPosition::new(214.0, FIRST_ROW_Y),
        button: PointerEventButton::Left,
    });
    let position = LogicalPosition::new(10.0, FIRST_ROW_Y);
    ui.window()
        .dispatch_event(WindowEvent::PointerMoved { position });
    ui.window().dispatch_event(WindowEvent::PointerReleased {
        position,
        button: PointerEventButton::Left,
    });

    // Both scope badges, the drag grip and the scrollbar compete with the name.
    let before = ui.window().take_snapshot().unwrap();
    profiles.set_row_data(0, StandardListViewItem::from("家庭网络"));
    let after = ui.window().take_snapshot().unwrap();
    assert!(
        before.as_bytes() != after.as_bytes(),
        "only an ellipsis is visible"
    );

    let weak = ui.as_weak();
    ui.on_select_profile(move |index| weak.unwrap().set_selected(index));
    click(&ui, 150.0, 204.0);
    assert_eq!(ui.get_selected(), -1);
}

#[test]
fn dragging_profile_rows_requests_a_move_only_for_a_valid_drop() {
    let (ui, adapter) = test_window();
    adapter.set_size(LogicalSize::new(760.0, 704.0));
    ui.set_ready(true);
    ui.set_profiles(
        Rc::new(VecModel::from(
            ["First", "Second", "Third"]
                .map(StandardListViewItem::from)
                .to_vec(),
        ))
        .into(),
    );
    ui.set_selected(1);
    ui.on_apply_profile(|_| panic!("a drag must never apply proxy settings"));
    let selection = Rc::new(Cell::new(None));
    let picked = selection.clone();
    ui.on_select_profile(move |index| picked.set(Some(index)));
    let moves = Rc::new(Cell::new(None));
    let dropped = moves.clone();
    ui.on_move_profile(move |from, to| dropped.set(Some((from, to))));

    let press = |y| {
        ui.window().dispatch_event(WindowEvent::PointerPressed {
            position: LogicalPosition::new(110.0, y),
            button: PointerEventButton::Left,
        });
    };
    let hover = |x, y| {
        ui.window().dispatch_event(WindowEvent::PointerMoved {
            position: LogicalPosition::new(x, y),
        });
    };
    let release = |x, y| {
        ui.window().dispatch_event(WindowEvent::PointerReleased {
            position: LogicalPosition::new(x, y),
            button: PointerEventButton::Left,
        });
    };
    ui.window().take_snapshot().unwrap();

    let (first, last) = (FIRST_ROW_Y, FIRST_ROW_Y + 2.0 * ROW_HEIGHT);
    press(first);
    release(110.0, first);
    assert_eq!(selection.replace(None), Some(0));
    assert_eq!(moves.get(), None);

    for (start, end, expected) in [(first, last, (0, 2)), (last, first, (2, 0))] {
        press(start);
        hover(110.0, end);
        // A live status refresh must leave the preview and drop target intact.
        ui.set_system_matches([true, false, true].as_slice().into());
        ui.set_environment_matches([true, true, false].as_slice().into());
        ui.window().take_snapshot().unwrap();
        assert_eq!(moves.get(), None);
        release(110.0, end);
        assert_eq!(moves.replace(None), Some(expected));
        assert_eq!(selection.get(), None);
    }

    press(last);
    hover(110.0, first);
    hover(110.0, last);
    release(110.0, last);
    assert_eq!(moves.get(), None);
    assert_eq!(selection.get(), None);
    // A drag back to the starting row cannot be the first half of a double-click.
    ui.set_selected(2);
    click(&ui, 110.0, last);
    assert_eq!(moves.get(), None);
    ui.set_selected(1);

    press(first);
    hover(260.0, last);
    release(260.0, last);
    assert_eq!(moves.get(), None);

    press(first);
    hover(110.0, last);
    press_key(&ui, Key::Escape);
    release(110.0, last);
    assert!(ui.window().is_visible());
    assert_eq!(moves.get(), None);

    press(first);
    hover(110.0, last);
    ui.window().dispatch_event(WindowEvent::PointerExited);
    release(110.0, last);
    assert_eq!(moves.get(), None);

    ui.set_dirty(true);
    press(first);
    hover(110.0, last);
    release(110.0, last);
    assert_eq!(moves.get(), None);

    ui.set_dirty(false);
    ui.set_profiles(
        Rc::new(VecModel::from_iter((1..=20).map(|number| {
            StandardListViewItem::from(format!("Profile {number}").as_str())
        })))
        .into(),
    );
    ui.window().take_snapshot().unwrap();
    ui.window().dispatch_event(WindowEvent::PointerScrolled {
        position: LogicalPosition::new(110.0, first),
        delta_x: 0.0,
        delta_y: -120.0,
    });
    ui.window().take_snapshot().unwrap();
    press(first);
    hover(110.0, last);
    release(110.0, last);
    assert_eq!(moves.get(), Some((3, 5)));
}

#[test]
fn bypass_scrollbars_do_not_cover_wrapped_text() {
    let (ui, adapter) = test_window();
    ui.set_ready(true);
    adapter.set_size(LogicalSize::new(760.0, 704.0));

    let empty = ui.window().take_snapshot().unwrap();
    // Full-width glyphs make any text drawn in the scrollbar gutter easy to detect.
    let bypass = "█".repeat(480);
    ui.set_windows_bypass(bypass.as_str().into());
    ui.set_no_proxy(bypass.into());
    let filled = ui.window().take_snapshot().unwrap();
    let stride = filled.width() as usize * 4;

    // The two bypass fields share the editor panel at its minimum width.
    for (editor_left, editor_value) in [
        (
            236,
            ProxyWindow::get_windows_bypass as fn(&ProxyWindow) -> _,
        ),
        (486, ProxyWindow::get_no_proxy),
    ] {
        let first_text_row = filled
            .as_bytes()
            .chunks_exact(stride)
            .zip(empty.as_bytes().chunks_exact(stride))
            .position(|(filled, empty)| {
                filled[(editor_left + 12) * 4..(editor_left + 36) * 4]
                    != empty[(editor_left + 12) * 4..(editor_left + 36) * 4]
            })
            .expect("bypass text is visible");
        let gutter = editor_left + 238 - 12 - 14..editor_left + 238 - 12;
        let has_text_in_gutter = filled
            .as_bytes()
            .chunks_exact(stride)
            .skip(first_text_row)
            .take(35)
            .any(|row| gutter.clone().any(|x| row[x * 4] < 100));
        assert!(
            !has_text_in_gutter,
            "scrollbar gutter contains text at x={editor_left}"
        );

        ui.window().dispatch_event(WindowEvent::PointerScrolled {
            position: LogicalPosition::new((editor_left + 30) as f32, (first_text_row + 10) as f32),
            delta_x: 0.0,
            delta_y: -12.0,
        });
        let scrolled = ui.window().take_snapshot().unwrap();
        let start = (first_text_row + 4) * stride + (editor_left + 12) * 4;
        assert_ne!(
            &filled.as_bytes()[start..start + 48],
            &scrolled.as_bytes()[start..start + 48],
            "long bypass text can still scroll at x={editor_left}"
        );

        // The taller window should offer more editing space, including below 128 px.
        click(
            &ui,
            (editor_left + 30) as f32,
            (first_text_row + 150) as f32,
        );
        ui.window()
            .dispatch_event(WindowEvent::KeyPressed { text: "A".into() });
        assert!(
            editor_value(&ui).contains('A'),
            "bypass editor is too short at x={editor_left}"
        );
    }
}

#[test]
fn long_status_names_do_not_paint_over_the_gap_or_editor() {
    let clock = Rc::new(Cell::new(Duration::ZERO));
    let (ui, adapter) = window_with_clock(clock.clone());
    ui.set_ready(true);
    ui.set_selected(0);
    ui.set_profile_name("长".repeat(80).into());
    for (w, h, gap) in [(760.0, 560.0, 132), (940.0, 660.0, 156)] {
        adapter.set_size(LogicalSize::new(w, h));
        ui.set_system_status("本机".into());
        ui.set_environment_status("公司".into());
        let before = ui.window().take_snapshot().unwrap();
        ui.set_system_status("长".repeat(80).into());
        ui.set_environment_status("W".repeat(80).into());
        let after = ui.window().take_snapshot().unwrap();
        let start = gap * before.width() as usize * 4;
        assert!(before.as_bytes()[start..] == after.as_bytes()[start..]);
    }
    // A long status should open a bounded tooltip, not cover the entire window.
    let before = ui.window().take_snapshot().unwrap();
    ui.window().dispatch_event(WindowEvent::PointerMoved {
        position: LogicalPosition::new(130.0, 117.0),
    });
    clock.set(Duration::from_secs(1));
    slint::platform::update_timers_and_animations();
    let after = ui.window().take_snapshot().unwrap();
    let changed = |x: usize| {
        (130..260).any(|y| {
            let p = (y * before.width() as usize + x) * 4;
            before.as_bytes()[p..p + 4] != after.as_bytes()[p..p + 4]
        })
    };
    assert!(changed(150));
    assert!(!changed(600));
}

#[test]
fn feedback_expires_only_after_the_latest_success_and_finished_broadcast() {
    let clock = Rc::new(Cell::new(Duration::ZERO));
    let (ui, adapter) = window_with_clock(clock.clone());
    adapter.set_size(LogicalSize::new(760.0, 560.0));
    let advance = |seconds| {
        slint::platform::update_timers_and_animations();
        clock.set(clock.get() + Duration::from_secs(seconds));
        slint::platform::update_timers_and_animations();
    };
    ui.invoke_report_result("已保存".into(), false);
    advance(4);
    ui.invoke_report_result("已保存".into(), false);
    advance(2);
    assert_eq!(ui.get_message(), "已保存");
    advance(4);
    assert_eq!(ui.get_message(), "");
    ui.invoke_report_result("已应用".into(), false);
    ui.set_notifying(true);
    advance(8);
    ui.set_notifying(false);
    assert_eq!(ui.get_message(), "已应用");
    advance(6);
    assert_eq!(ui.get_message(), "");
    // Editing immediately after a save should never leave a stale "saved" message.
    ui.invoke_report_result("已保存".into(), false);
    ui.set_dirty(true);
    advance(0);
    assert_eq!(ui.get_message(), "");
    ui.invoke_report_result("读取失败".into(), true);
    advance(30);
    assert_eq!(ui.get_message(), "读取失败");
}

#[test]
fn latency_results_and_retest_remain_available_while_editing() {
    let (ui, adapter) = test_window();
    ui.set_ready(true);
    ui.set_profile_name("Draft".into());
    ui.set_dirty(true);
    let calls = Rc::new(Cell::new(0));
    let measured = calls.clone();
    ui.on_measure_latency(move || measured.set(measured.get() + 1));
    let snapshot = || ui.window().take_snapshot().unwrap();

    for scale_factor in [1.0, 1.25, 1.5, 2.0] {
        ui.window()
            .dispatch_event(WindowEvent::ScaleFactorChanged { scale_factor });
        adapter.set_size(LogicalSize::new(760.0, 560.0));
        calls.set(0);
        ui.set_system_latency(Latency::default());
        ui.set_environment_latency(Latency::default());
        let pending = snapshot();
        ui.set_system_latency(Latency {
            gstatic: "4321 ms".into(),
            cloudflare: "HTTP 302".into(),
        });
        let first = snapshot();
        click(&ui, 320.0, 516.0);
        assert_eq!(calls.get(), 0, "environment still pending");
        ui.set_environment_latency(Latency {
            gstatic: "失败".into(),
            cloudflare: "需验证".into(),
        });
        let both = snapshot();
        let card = |bytes: &[u8], left: f32| {
            let stride = both.width() as usize * 4;
            let start = (left * scale_factor) as usize * 4;
            let end = ((left + 350.0) * scale_factor) as usize * 4;
            ((60.0 * scale_factor) as usize..(132.0 * scale_factor) as usize)
                .flat_map(|y| &bytes[y * stride + start..y * stride + end])
                .copied()
                .collect::<Vec<_>>()
        };
        for (left, system) in [(20.0, true), (386.0, false)] {
            let initial = card(pending.as_bytes(), left);
            let middle = card(first.as_bytes(), left);
            let final_pixels = card(both.as_bytes(), left);
            assert_eq!(initial != middle, system);
            assert_eq!(middle != final_pixels, !system);
            if !system {
                // A challenge should use the amber warning color even alongside a red failure.
                assert!(final_pixels.chunks_exact(4).any(|pixel| {
                    pixel[0] > pixel[1] && pixel[1] > pixel[2].saturating_add(30)
                }));
            }
        }
        click(&ui, 320.0, 516.0);
        assert_eq!(calls.get(), 1, "at scale {scale_factor}");
        assert!(ui.get_dirty());
        assert_eq!(ui.get_profile_name(), "Draft");
    }
}

#[test]
fn applying_both_keeps_the_form_in_place_during_notification() {
    let (ui, adapter) = test_window();
    ui.set_ready(true);
    ui.set_profiles(Rc::new(VecModel::from(vec![StandardListViewItem::from("本机代理")])).into());
    ui.set_selected(0);
    ui.set_windows_bypass("*.example.test;<local>".into());
    ui.set_no_proxy("localhost,127.0.0.1".into());
    ui.set_system_status("手动代理已关闭".into());
    ui.set_environment_status("未设置 HTTP(S)_PROXY".into());

    let weak = ui.as_weak();
    ui.on_apply_profile(move |scope| {
        assert_eq!(scope, ApplyScope::Both);
        let ui = weak.unwrap();
        ui.set_system_status("本机代理".into());
        ui.set_environment_status("本机代理".into());
        ui.invoke_report_result(
            "已应用到系统代理和环境变量。已打开的终端可能需要重启。".into(),
            false,
        );
        ui.set_notifying(true);
    });

    for scale_factor in [1.0, 1.25, 1.5, 2.0] {
        ui.window()
            .dispatch_event(WindowEvent::ScaleFactorChanged { scale_factor });
        for (width, height) in [(760.0, 560.0), (940.0, 660.0), (940.0, 744.0)] {
            adapter.set_size(LogicalSize::new(width, height));
            ui.invoke_report_result("".into(), false);
            let before = footer_top(&ui);
            assert!(before >= ((height - 90.0) * scale_factor) as u32);

            ui.invoke_apply_profile(ApplyScope::Both);
            let pending = footer_top(&ui);
            ui.set_notifying(false);
            let after = footer_top(&ui);

            assert_eq!(
                (pending, after),
                (before, before),
                "at {width}×{height}, scale {scale_factor}"
            );
        }
    }
}

#[test]
fn recovery_and_notification_actions_fit_at_minimum_height() {
    let (ui, adapter) = test_window();
    ui.set_ready(true);
    let calls = Rc::new(Cell::new((0, 0)));
    let recovery_calls = calls.clone();
    ui.on_acknowledge_recovery(move || {
        let (recovery, retry) = recovery_calls.get();
        recovery_calls.set((recovery + 1, retry));
    });
    let retry_calls = calls.clone();
    ui.on_retry_notification(move || {
        let (recovery, retry) = retry_calls.get();
        retry_calls.set((recovery, retry + 1));
    });

    for scale_factor in [1.0, 1.25, 1.5, 2.0] {
        ui.window()
            .dispatch_event(WindowEvent::ScaleFactorChanged { scale_factor });
        adapter.set_size(LogicalSize::new(760.0, 560.0));
        ui.set_environment_needs_recovery(true);
        ui.invoke_report_result("已关闭系统代理。".into(), false);
        ui.set_notification_error("通知其他应用刷新环境变量失败，请重试。".into());

        let snapshot = ui.window().take_snapshot().unwrap();
        let (width, height) = (snapshot.width() as usize, snapshot.height() as usize);
        let feedback_at = |logical_y: f32| {
            let x = width / 2;
            let y = (logical_y * scale_factor) as usize;
            let offset = (y * width + x) * 4;
            assert!(y < height);
            snapshot.as_bytes()[offset..offset + 4] == [255, 240, 239, 255]
        };
        // Both buttons should fit with the footer's bottom padding still visible.
        assert!(
            feedback_at(546.0),
            "footer was clipped at scale {scale_factor}"
        );
        assert!(
            !feedback_at(552.0),
            "footer overflowed at scale {scale_factor}"
        );
        calls.set((0, 0));
        click(&ui, 582.0, 522.0);
        click(&ui, 692.0, 522.0);
        assert_eq!(calls.get(), (1, 1), "at scale {scale_factor}");
    }
}

#[test]
fn deleting_a_saved_profile_requires_confirmation_and_escape_cancels() {
    let (ui, adapter) = test_window();
    adapter.set_size(LogicalSize::new(760.0, 560.0));
    ui.set_ready(true);
    ui.set_profiles(Rc::new(VecModel::from(vec![StandardListViewItem::from("Office")])).into());
    ui.set_selected(0);
    ui.set_profile_name("Office".into());
    let deletes = Rc::new(Cell::new(0));
    let calls = deletes.clone();
    ui.on_delete_profile(move || calls.set(calls.get() + 1));
    ui.window().take_snapshot().unwrap();
    click(&ui, 687.0, 175.0);
    assert_eq!(deletes.get(), 0);
    press_key(&ui, Key::Escape);
    assert!(ui.window().is_visible());
    assert_eq!(deletes.get(), 0);
    click(&ui, 687.0, 175.0);
    // Enter must default to cancel. Only explicit focus on the destructive action accepts.
    press_key(&ui, Key::Return);
    assert_eq!(deletes.get(), 0);
    click(&ui, 687.0, 175.0);
    press_key(&ui, Key::Tab);
    press_key(&ui, Key::Return);
    assert_eq!(deletes.get(), 1);
    click(&ui, 687.0, 175.0);
    click(&ui, 510.0, 338.0);
    assert_eq!(deletes.get(), 2);
}

#[test]
fn unavailable_profile_storage_does_not_allow_unsavable_edits() {
    let (ui, adapter) = test_window();
    adapter.set_size(LogicalSize::new(760.0, 560.0));
    for ready in [false, true] {
        ui.set_ready(ready);
        for y in [245.0, 318.0] {
            click(&ui, 270.0, y);
            ui.window()
                .dispatch_event(WindowEvent::KeyPressed { text: "A".into() });
        }
        let expected = if ready { "A" } else { "" };
        assert_eq!(ui.get_profile_name(), expected);
        assert_eq!(ui.get_windows_bypass(), expected);
        assert_eq!(ui.get_dirty(), ready);
    }
}

#[test]
fn saving_with_enter_keeps_window_shortcuts_available() {
    let (ui, adapter) = test_window();
    adapter.set_size(LogicalSize::new(760.0, 560.0));
    ui.set_ready(true);
    ui.set_dirty(true);
    let weak = ui.as_weak();
    ui.on_save_profile(move || {
        let ui = weak.unwrap();
        ui.set_profiles(Rc::new(VecModel::from(vec![StandardListViewItem::from("Office")])).into());
        ui.set_selected(0);
        ui.set_dirty(false);
    });
    let weak = ui.as_weak();
    ui.on_select_profile(move |index| weak.unwrap().set_selected(index));
    // The theme selector, three reset buttons and discard precede save.
    for _ in 0..6 {
        press_key(&ui, Key::Tab);
    }
    press_key(&ui, Key::Return);
    assert_eq!(ui.get_selected(), 0);
    ui.window().take_snapshot().unwrap();
    shortcut(&ui, "n");
    assert_eq!(ui.get_selected(), -1);
}

#[test]
fn keyboard_cannot_repeat_a_focused_action_during_notification() {
    let (ui, adapter) = test_window();
    adapter.set_size(LogicalSize::new(760.0, 560.0));
    ui.set_ready(true);
    let calls = Rc::new(Cell::new(0));
    let resets = calls.clone();
    ui.on_reset_settings(move |_| resets.set(resets.get() + 1));
    press_key(&ui, Key::Tab); // Theme selector
    press_key(&ui, Key::Tab);
    press_key(&ui, Key::Return);
    assert_eq!(calls.get(), 1);
    ui.set_notifying(true);
    press_key(&ui, Key::Return);
    press_key(&ui, Key::Space);
    assert_eq!(calls.get(), 1);
}

#[test]
fn compact_scope_buttons_apply_only_to_available_destinations() {
    let (ui, adapter) = test_window();
    adapter.set_size(LogicalSize::new(760.0, 560.0));
    ui.set_ready(true);
    ui.set_profiles(Rc::new(VecModel::from(vec![StandardListViewItem::from("Office")])).into());
    ui.set_selected(0);
    let applied = Rc::new(Cell::new(None));
    let calls = applied.clone();
    ui.on_apply_profile(move |scope| calls.set(Some(scope)));
    let check = |system, environment, both| {
        for (x, expected) in [(416.0, system), (545.0, environment), (670.0, both)] {
            click(
                &ui,
                x,
                if ui.get_system_needs_recovery() || ui.get_environment_needs_recovery() {
                    454.0
                } else {
                    516.0
                },
            );
            assert_eq!(applied.take(), expected, "at x={x}");
        }
    };
    check(
        Some(ApplyScope::System),
        Some(ApplyScope::Environment),
        Some(ApplyScope::Both),
    );
    ui.set_system_needs_recovery(true);
    check(None, Some(ApplyScope::Environment), None);
    ui.set_system_needs_recovery(false);
    ui.set_environment_needs_recovery(true);
    check(Some(ApplyScope::System), None, None);
    ui.set_environment_needs_recovery(false);
    ui.set_notifying(true);
    check(None, None, None);
    ui.set_notifying(false);
    ui.set_dirty(true);
    check(None, None, None);

    // Resetting a scope is independent of the draft, but must wait for broadcasts.
    let reset = Rc::new(Cell::new(None));
    let calls = reset.clone();
    ui.on_reset_settings(move |scope| calls.set(Some(scope)));
    for (x, y, scope) in [
        (320.0, 96.0, ApplyScope::System),
        (685.0, 96.0, ApplyScope::Environment),
        (680.0, 30.0, ApplyScope::Both),
    ] {
        ui.set_notifying(true);
        click(&ui, x, y);
        assert_eq!(reset.take(), None);
        ui.set_notifying(false);
        click(&ui, x, y);
        assert_eq!(reset.take(), Some(scope));
    }
}

#[test]
fn escape_and_native_close_protect_unsaved_edits() {
    let (ui, adapter) = test_window();
    ui.set_ready(true);
    adapter.set_size(LogicalSize::new(760.0, 704.0));

    ui.on_save_profile(|| panic!("save shortcut escaped the confirmation dialog"));
    ui.on_discard_profile(|| panic!("clicked through the confirmation dialog"));
    let weak = ui.as_weak();
    ui.window().on_close_requested(move || {
        if !weak.unwrap().invoke_allow_close() {
            slint::CloseRequestResponse::KeepWindowShown
        } else {
            slint::CloseRequestResponse::HideWindow
        }
    });

    press_key(&ui, Key::Escape);
    assert!(!ui.window().is_visible());
    ui.show().unwrap();
    adapter.set_size(LogicalSize::new(760.0, 704.0));
    click(&ui, 160.0, 204.0);
    ui.window()
        .dispatch_event(WindowEvent::KeyPressed { text: "A".into() });
    assert_eq!(ui.get_profile_name(), "A");
    press_key(&ui, Key::Escape);
    assert!(ui.window().is_visible());
    click(&ui, 550.0, 204.0);
    shortcut(&ui, "s");
    press_key(&ui, Key::Escape);
    assert!(ui.window().is_visible());
    assert!(ui.get_dirty());
    assert_eq!(ui.get_profile_name(), "A");
    ui.window().dispatch_event(WindowEvent::CloseRequested);
    assert!(ui.window().is_visible());
    click(&ui, 510.0, 410.0);
    assert!(!ui.window().is_visible());
}

#[test]
fn new_profile_action_is_centered_in_the_sidebar_header_button() {
    let (ui, adapter) = test_window();
    ui.set_ready(true);
    for scale_factor in [1.0, 1.25, 1.5, 2.0] {
        ui.window()
            .dispatch_event(WindowEvent::ScaleFactorChanged { scale_factor });
        for (width, height, center_y) in [(760.0, 560.0, 176.0), (940.0, 660.0, 204.0)] {
            adapter.set_size(LogicalSize::new(width, height));
            let snapshot = ui.window().take_snapshot().unwrap();
            let px = |value: f32| (value * scale_factor).round() as usize;
            let has_ink = |x: usize, y: usize| {
                snapshot.as_bytes()[(y * snapshot.width() as usize + x) * 4] < 145
            };
            let rows = px(center_y - 14.0)..px(center_y + 14.0);
            // Check the icon and label together, excluding the count beside the title.
            let mut columns =
                (px(127.0)..px(194.0)).filter(|&x| rows.clone().any(|y| has_ink(x, y)));
            let left = columns.next().expect("label is visible");
            let right = columns.next_back().unwrap() + 1;
            assert!(
                (left + right).abs_diff(px(321.0)) <= px(4.0),
                "ink spans {left}..{right} at {width}×{height}, scale {scale_factor}"
            );
            // Compare visible strokes, since the SVG and font have different margins.
            let bounds = |columns: std::ops::Range<usize>| {
                let mut ink = rows
                    .clone()
                    .filter(|&y| columns.clone().any(|x| has_ink(x, y)));
                (ink.next().unwrap(), ink.next_back().unwrap())
            };
            let icon = bounds(left..px(155.0));
            let label = bounds(px(155.0)..right);
            // Allow one physical pixel of rasterization rounding at higher DPI.
            let tolerance = usize::from(scale_factor > 1.0);
            assert!(
                icon.0.abs_diff(label.0) <= tolerance && icon.1.abs_diff(label.1) <= tolerance,
                "plus {icon:?}, label {label:?} at {width}×{height}, scale {scale_factor}"
            );
        }
    }
}

#[test]
fn new_profile_action_only_fills_on_hover_and_keeps_keyboard_focus_visible() {
    let (ui, adapter) = test_window();
    adapter.set_size(LogicalSize::new(940.0, 660.0));
    ui.set_ready(true);
    // Sample the left padding, clear of the plus icon and the focus outline.
    let pixel = |x: usize| {
        let image = ui.window().take_snapshot().unwrap();
        let offset = (204 * image.width() as usize + x) * 4;
        image.as_bytes()[offset..offset + 3].to_vec()
    };
    let move_to = |x| {
        ui.window().dispatch_event(WindowEvent::PointerMoved {
            position: LogicalPosition::new(x, 204.0),
        });
    };
    assert_eq!(pixel(131), [255, 255, 255]);
    move_to(131.0);
    assert_eq!(pixel(131), [235, 241, 255]);
    ui.set_dirty(true);
    assert_eq!(pixel(131), [255, 255, 255]);
    move_to(210.0);
    ui.set_dirty(false);
    for _ in 0..5 {
        press_key(&ui, Key::Tab);
    }
    assert_eq!(pixel(131), [255, 255, 255]);
    assert_eq!(pixel(128), [21, 56, 136]);
}

#[test]
fn creating_a_profile_focuses_the_name_field() {
    let (ui, adapter) = test_window();
    ui.set_ready(true);
    ui.set_profiles(Rc::new(VecModel::from(vec![StandardListViewItem::from("本机代理")])).into());
    ui.set_selected(0);
    let weak = ui.as_weak();
    ui.on_select_profile(move |index| weak.unwrap().set_selected(index));
    adapter.set_size(LogicalSize::new(760.0, 704.0));

    click(&ui, 160.0, 204.0);
    assert_eq!(ui.get_selected(), -1);
    ui.window()
        .dispatch_event(WindowEvent::KeyPressed { text: "A".into() });
    assert_eq!(ui.get_profile_name(), "A");
    assert!(ui.get_dirty());
}

#[test]
fn system_theme_tracks_changes_and_manual_choices_override_them() {
    let (ui, adapter) = test_window();
    adapter.set_size(LogicalSize::new(940.0, 660.0));
    let is_dark = || ui.window().take_snapshot().unwrap().as_bytes()[0] < 100;
    assert_eq!(ui.get_theme_mode(), ThemeMode::System);
    ui.invoke_system_theme_changed(true);
    assert!(is_dark());
    press_key(&ui, Key::Tab);
    press_key(&ui, Key::RightArrow);
    assert_eq!(ui.get_theme_mode(), ThemeMode::Light);
    assert!(!is_dark());
    ui.invoke_system_theme_changed(false);
    ui.invoke_system_theme_changed(true);
    assert!(!is_dark());
    press_key(&ui, Key::LeftArrow);
    assert_eq!(ui.get_theme_mode(), ThemeMode::System);
    assert!(is_dark());
    ui.invoke_system_theme_changed(false);
    assert!(!is_dark());
}

#[test]
fn header_renders_shared_and_separate_addresses_and_keeps_controls_reachable() {
    let (ui, adapter) = test_window();
    adapter.set_size(LogicalSize::new(760.0, 560.0));
    ui.set_ready(true);
    assert!(!ui.get_shared_profile());
    ui.set_system_overview("127.0.0.1".into());
    ui.set_environment_overview("127.0.0.1".into());
    ui.set_system_port(7890);
    ui.set_environment_port(7890);
    let snapshot = || ui.window().take_snapshot().unwrap();
    let split = snapshot();
    ui.set_shared_profile(true);
    let shared = snapshot();
    let header = 760 * 58 * 4;
    assert!(split.as_bytes()[..header] != shared.as_bytes()[..header]);
    ui.set_host("draft.example.test".into());
    ui.set_port("8000".into());
    ui.set_dirty(true);
    assert!(&snapshot().as_bytes()[..header] == &shared.as_bytes()[..header]);
    ui.set_shared_profile(false);
    let long = format!("{}example.test", "subdomain.".repeat(20));
    ui.set_system_overview(long.as_str().into());
    ui.set_environment_overview(long.into());
    ui.set_environment_port(12345);
    let before = snapshot();
    ui.set_environment_port(54321);
    assert!(
        snapshot().as_bytes()[..header] != before.as_bytes()[..header],
        "even a long hostname must leave its port visible"
    );
    let calls = Rc::new(Cell::new(None));
    let reset = calls.clone();
    ui.on_reset_settings(move |scope| reset.set(Some(scope)));
    let _ = snapshot();
    click(&ui, 582.0, 30.0);
    assert_eq!(ui.get_theme_mode(), ThemeMode::Dark);
    click(&ui, 680.0, 30.0);
    assert_eq!(calls.get(), Some(ApplyScope::Both));
}

#[test]
fn switching_themes_updates_the_form_without_losing_the_draft() {
    let (ui, adapter) = test_window();
    ui.set_ready(true);
    ui.set_profile_name("Draft".into());
    ui.set_dirty(true);
    adapter.set_size(LogicalSize::new(760.0, 560.0));
    let sample = |x: usize, y: usize| {
        let image = ui.window().take_snapshot().unwrap();
        let offset = (y * image.width() as usize + x) * 4;
        image.as_bytes()[offset..offset + 3].to_vec()
    };
    click(&ui, 582.0, 30.0);
    // Canvas, sidebar, editor and action bar must change together.
    for (x, y) in [(5, 5), (40, 195), (335, 240), (60, 502)] {
        assert!(sample(x, y)[0] < 110, "still light at {x}, {y}");
    }
    click(&ui, 544.0, 30.0);
    assert!(sample(5, 5)[0] > 210);
    click(&ui, 510.0, 30.0);
    assert_eq!(ui.get_theme_mode(), ThemeMode::System);
    assert!(ui.get_dirty());
    assert_eq!(ui.get_profile_name(), "Draft");
}

fn click(ui: &ProxyWindow, x: f32, y: f32) {
    let position = LogicalPosition::new(x, y);
    ui.window()
        .dispatch_event(WindowEvent::PointerMoved { position });
    ui.window().dispatch_event(WindowEvent::PointerPressed {
        position,
        button: PointerEventButton::Left,
    });
    ui.window().dispatch_event(WindowEvent::PointerReleased {
        position,
        button: PointerEventButton::Left,
    });
}

fn footer_top(ui: &ProxyWindow) -> u32 {
    let pixels = ui.window().take_snapshot().unwrap();
    // Find the last panel below the canvas gap without depending on the feedback color.
    let x = pixels.width() as usize / 2;
    pixels
        .as_bytes()
        .chunks_exact(pixels.width() as usize * 4)
        .enumerate()
        .rev()
        .skip_while(|(_, row)| row[x * 4..x * 4 + 4] == [244, 246, 251, 255])
        .find(|(_, row)| row[x * 4..x * 4 + 4] == [244, 246, 251, 255])
        .map(|(y, _)| y as u32)
        .expect("status footer is visible")
}
