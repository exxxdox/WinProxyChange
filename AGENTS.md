# Repository Guidelines

## Project Structure

WinProxyChange is a Windows desktop app for managing saved HTTP proxy profiles. `src/lib.rs` owns profile validation, persistence, and apply and rollback logic. `src/main.rs` connects the Slint UI to the app. `src/windows.rs` handles WinINet and user environment variables, and `src/window_position.rs` manages window placement. `ui/app.slint` defines the interface, `ui/` holds icon assets, and `build.rs` compiles the UI and embeds the Windows icon. Integration tests live in `tests/`. Update `docs/usage.md` when user-facing behavior changes. Put scratch files in the ignored `tmp/` directory.

## Build, Test, and Run

Use Windows with the Visual Studio Build Tools Desktop development with C++ workload and a Windows SDK. `mise.toml` pins the Rust toolchain.

- `mise install` installs the configured toolchain.
- `mise run run` launches the desktop app with `cargo run --locked`.
- `mise run test` runs `cargo test --locked`.
- `mise run build` builds `target/release/win-proxy-change.exe` with `cargo build --locked --release`.

## Coding Style

Use Rust 2024 and four-space indentation. Use `snake_case` for functions and modules and `PascalCase` for types. Check Rust formatting with `mise exec -- cargo fmt --all -- --check`. Explain why a code change is needed when its rationale is unclear from the code. Keep Windows API calls in the Windows backend so workflow tests can use a fake backend.

## Testing

Add or update a failing test before changing behavior. Use descriptive `snake_case` names such as `failed_switch_rolls_back_to_the_preceding_state`. Put proxy workflow tests in `tests/proxy_workflow.rs` and Windows-only Slint layout tests in `tests/window_layout.rs`. Run the full suite on Windows for platform or UI changes. Cover affected proxy scopes and failure or rollback behavior when changing how settings are written.

## Commits and Pull Requests

Make one verified logical change per commit. Use concise English imperative subjects, such as `Remember the Windows app window position`. Target `main` and use a merge commit when integrating branches. In a pull request, explain the change, report verification, link related issues when available, and include screenshots for visible UI changes. Version tags such as `v0.1.0` trigger the Windows release workflow for commits in `main` history.
