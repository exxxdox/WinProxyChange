#![cfg(windows)]

use std::{cell::Cell, rc::Rc};

use slint::platform::software_renderer::{MinimalSoftwareWindow, RepaintBufferType};
use slint::platform::{Platform, PointerEventButton, WindowAdapter, WindowEvent};
use slint::{ComponentHandle, LogicalPosition, LogicalSize, StandardListViewItem, VecModel};

slint::include_modules!();

struct LayoutPlatform(Rc<MinimalSoftwareWindow>);

impl Platform for LayoutPlatform {
    fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, slint::PlatformError> {
        Ok(self.0.clone())
    }
}

#[test]
fn dragging_profile_rows_requests_a_move_only_for_a_valid_drop() {
    let adapter = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    slint::platform::set_platform(Box::new(LayoutPlatform(adapter.clone()))).unwrap();
    let ui = ProxyWindow::new().unwrap();
    ui.show().unwrap();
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

    let (first, last) = (325.0, 405.0);
    press(first);
    release(110.0, first);
    assert_eq!(selection.replace(None), Some(0));
    assert_eq!(moves.get(), None);

    for (start, end, expected) in [(first, last, (0, 2)), (last, first, (2, 0))] {
        press(start);
        hover(110.0, end);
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

    press(first);
    hover(260.0, last);
    release(260.0, last);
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
    let adapter = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    slint::platform::set_platform(Box::new(LayoutPlatform(adapter.clone()))).unwrap();
    let ui = ProxyWindow::new().unwrap();
    ui.show().unwrap();
    adapter.set_size(LogicalSize::new(760.0, 704.0));

    let empty = ui.window().take_snapshot().unwrap();
    // Full-width glyphs make any text drawn in the scrollbar gutter easy to detect.
    let bypass = "█".repeat(180);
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

        // Check that the extra height is part of the editable area at minimum window size.
        click(
            &ui,
            (editor_left + 30) as f32,
            (first_text_row + 100) as f32,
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
fn applying_both_keeps_the_form_in_place_during_notification() {
    let adapter = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    slint::platform::set_platform(Box::new(LayoutPlatform(adapter.clone()))).unwrap();
    let ui = ProxyWindow::new().unwrap();
    ui.show().unwrap();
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
        ui.set_message("已应用到系统代理和环境变量。已打开的终端可能需要重启。".into());
        ui.set_notifying(true);
    });

    for scale_factor in [1.0, 1.25, 1.5, 2.0] {
        ui.window()
            .dispatch_event(WindowEvent::ScaleFactorChanged { scale_factor });
        for (width, height) in [(760.0, 704.0), (940.0, 744.0)] {
            adapter.set_size(LogicalSize::new(width, height));
            ui.set_message("".into());
            let before = footer_top(&ui);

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
    let adapter = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    slint::platform::set_platform(Box::new(LayoutPlatform(adapter.clone()))).unwrap();
    let ui = ProxyWindow::new().unwrap();
    ui.show().unwrap();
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
        adapter.set_size(LogicalSize::new(760.0, 704.0));
        ui.set_environment_needs_recovery(true);
        ui.set_message("已关闭系统代理。".into());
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
            feedback_at(679.0),
            "footer was clipped at scale {scale_factor}"
        );
        assert!(
            !feedback_at(689.0),
            "footer overflowed at scale {scale_factor}"
        );
        calls.set((0, 0));
        click(&ui, 582.0, 652.0);
        click(&ui, 692.0, 652.0);
        assert_eq!(calls.get(), (1, 1), "at scale {scale_factor}");
    }
}

#[test]
fn escape_requests_normal_window_close_with_or_without_an_active_editor() {
    let adapter = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    slint::platform::set_platform(Box::new(LayoutPlatform(adapter.clone()))).unwrap();
    let ui = ProxyWindow::new().unwrap();
    ui.show().unwrap();
    ui.set_ready(true);
    adapter.set_size(LogicalSize::new(760.0, 704.0));

    let close_requests = Rc::new(Cell::new(0));
    let calls = close_requests.clone();
    ui.window().on_close_requested(move || {
        calls.set(calls.get() + 1);
        if calls.get() == 1 {
            slint::CloseRequestResponse::KeepWindowShown
        } else {
            slint::CloseRequestResponse::HideWindow
        }
    });

    let press_escape = || {
        ui.window().dispatch_event(WindowEvent::KeyPressed {
            text: slint::platform::Key::Escape.into(),
        });
    };
    press_escape();
    assert_eq!(close_requests.get(), 1);
    assert!(ui.window().is_visible());

    click(&ui, 114.0, 279.0);
    ui.window()
        .dispatch_event(WindowEvent::KeyPressed { text: "A".into() });
    assert_eq!(ui.get_profile_name(), "A");
    assert_eq!(close_requests.get(), 1);

    press_escape();
    assert_eq!(close_requests.get(), 2);
    assert!(!ui.window().is_visible());
}

#[test]
fn creating_a_profile_focuses_the_name_field() {
    let adapter = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    slint::platform::set_platform(Box::new(LayoutPlatform(adapter.clone()))).unwrap();
    let ui = ProxyWindow::new().unwrap();
    ui.show().unwrap();
    ui.set_ready(true);
    ui.set_profiles(Rc::new(VecModel::from(vec![StandardListViewItem::from("本机代理")])).into());
    ui.set_selected(0);
    let weak = ui.as_weak();
    ui.on_select_profile(move |index| weak.unwrap().set_selected(index));
    adapter.set_size(LogicalSize::new(760.0, 704.0));

    click(&ui, 114.0, 279.0);
    assert_eq!(ui.get_selected(), -1);
    ui.window()
        .dispatch_event(WindowEvent::KeyPressed { text: "A".into() });
    assert_eq!(ui.get_profile_name(), "A");
    assert!(ui.get_dirty());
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
    // The footer and form share a vertical layout, so a moving footer resizes the form.
    let x = pixels.width() as usize / 2;
    pixels
        .as_bytes()
        .chunks_exact(pixels.width() as usize * 4)
        .enumerate()
        .skip(pixels.height() as usize / 2)
        .find(|(_, row)| row[x * 4..x * 4 + 4] == [232, 240, 249, 255])
        .map(|(y, _)| y as u32)
        .expect("status footer is visible")
}
