# WinProxyChange

WinProxyChange 是一个 Windows 桌面应用，可保存多套 HTTP 代理配置，并同步更新当前用户的 Windows 手动代理和命令行代理环境变量。

## 开发与运行

使用 mise 管理 Rust。Windows 还需要 Visual Studio Build Tools 的「使用 C++ 的桌面开发」工作负载和 Windows SDK。

```powershell
mise install
mise run run
mise run test
mise run build
```

发布版可执行文件位于 `target/release/win-proxy-change.exe`。

## 使用

1. 新建配置，填写名称、代理主机和端口并保存。主机支持域名、IPv4 和 IPv6，例如 `127.0.0.1` 或 `::1`。
2. Windows 绕过列表使用分号，例如 `*.example.test;<local>`。`NO_PROXY` 使用逗号，例如 `localhost,127.0.0.1,.example.test`。两处都可留空，匹配效果取决于客户端。
3. 选择已保存的配置，点击「切换到此配置」。应用开启 Windows 手动代理，并将 `HTTP_PROXY` 与 `HTTPS_PROXY` 指向同一 HTTP 代理。HTTPS 请求由支持的客户端通过该代理建立隧道。
4. 点击「重置系统设置」，恢复应用首次切换前的手动代理与三个用户环境变量。原来缺失的变量会被删除，已保存的配置会保留。如果切换期间从其他工具修改了这些设置，重置仍以备份为准。

配置和恢复备份位于当前用户的本地应用数据目录 `WinProxyChange/state.json`。应用启动时读取配置，点击切换或重置才会修改系统设置。切换后，已打开的终端和部分应用可能需要重启。

## 其他代理覆盖点

- **PAC 和自动检测（WPAD）**。Windows 可同时启用自动配置和手动代理。若需要让每套配置精确控制代理来源，可以在配置中增加独立的 PAC 和自动检测开关。当前切换保留已有自动配置设置。
- **WinHTTP**。如果目标是使用 WinHTTP 的程序或服务，可先检查它读取用户设置、机器设置还是程序自己的设置，再提供可选的 WinHTTP 配置。部分服务使用独立账户，修改机器范围可能需要管理员权限。
- **应用自身代理**。Git、浏览器、包管理器、WSL 或容器可能有独立设置。按实际使用的软件增加可选集成或诊断，可以明确哪个配置正在生效。
- **VPN 和拨号连接**。部分连接可以单独配置代理。需要时可为配置增加目标连接选择，并为每条连接保存独立的恢复备份。
- **ALL_PROXY**。部分命令行工具支持这个通用变量。若实际工具依赖它，可将其作为可选项，并说明它与按协议变量的优先级由客户端决定。
