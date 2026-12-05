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

## 发布 Windows 版本

将要发布的提交推送到 `main`，再为该提交推送一个以 `v` 开头的标签，例如 `v0.1.0`。GitHub Actions 会检查标签指向的提交是否在 `main` 历史中。构建成功后，对应的 GitHub Release 会提供 `win-proxy-change.exe` 下载。

## 使用

1. 在左侧「代理配置」栏点击「新建」，在右侧填写名称、代理主机和端口后保存。主机支持域名、IPv4 和 IPv6，例如 `127.0.0.1` 或 `::1`。
2. Windows 绕过列表使用分号，例如 `*.example.test;<local>`。`NO_PROXY` 使用逗号，例如 `localhost,127.0.0.1,.example.test`。两处都可留空，匹配效果取决于客户端。留空的 `NO_PROXY` 会在应用环境变量时删除当前用户的旧值。长内容会自动折行，可在框内滚动查看。按回车不会换行，粘贴的换行会转换为空格，条目仍用原来的分隔符区分。
3. 选中已保存的配置后，在右侧底部的「应用范围」选择「仅系统代理」、「仅环境变量」或「同时应用」。系统代理范围会启用 Windows 手动代理并设置地址、端口和绕过列表。环境变量范围会设置当前用户的 `HTTP_PROXY`、`HTTPS_PROXY` 和 `NO_PROXY`。前两个变量指向同一 HTTP 代理，HTTPS 请求由支持的客户端通过该代理建立隧道。顶部的状态卡每两秒更新一次。与已保存配置匹配时会显示配置名称，外部修改也会反映在状态中。
4. 选中已保存的配置，点击「复制配置」。应用会保存并选中新副本，名称自动避开重名。
5. 状态卡内的「关闭系统代理」关闭 Windows 手动代理，「删除环境变量」删除当前用户的 `HTTP_PROXY` 和 `HTTPS_PROXY`。右上角的「清除全部」执行两项操作。Windows 代理地址、端口、绕过列表、PAC、WPAD、`NO_PROXY` 和已保存的配置会保留。组织策略管理系统代理时，仍可单独删除环境变量。

若上次更新中断或回滚未完成，先检查顶部显示的当前设置。点击「保留当前设置」可确认现状并解除操作限制，只会清除软件自己的中断记录。重启后，该记录只保留受影响的范围，旧值无法通过它还原。

配置文件位于 `~/.config/win-proxy-change/state.json`，其中 `~` 是当前 Windows 用户的主目录。应用启动时读取配置，点击切换或重置才会修改系统设置。环境变量操作完成后，应用会通知其他应用刷新。若通知失败，点击「重试通知」可重新广播。已打开的终端和部分应用可能需要重启。

## 开源许可

WinProxyChange 的自有源码采用 MIT 许可，详见 [LICENSE](../LICENSE)。Windows 界面使用 Slint，第三方组件适用各自的许可。

按 [Slint Royalty-Free 2.0](https://github.com/slint-ui/slint/blob/v1.19.1/LICENSES/LicenseRef-Slint-Royalty-free-2.0.md) 分发 Windows 可执行文件时，请在公开下载页的醒目位置展示官方 **Made with Slint** 徽标。也可通过应用顶层菜单打开的「关于」对话框展示 `AboutSlint` 组件。如果应用没有「关于」页面或对话框，可在启动画面展示该组件。

## 其他代理覆盖点

- **PAC 和自动检测（WPAD）**。Windows 可同时启用自动配置和手动代理。若需要让每套配置精确控制代理来源，可以在配置中增加独立的 PAC 和自动检测开关。当前切换保留已有自动配置设置。
- **WinHTTP**。如果目标是使用 WinHTTP 的程序或服务，可先检查它读取用户设置、机器设置还是程序自己的设置，再提供可选的 WinHTTP 配置。部分服务使用独立账户，修改机器范围可能需要管理员权限。
- **应用自身代理**。Git、浏览器、包管理器、WSL 或容器可能有独立设置。按实际使用的软件增加可选集成或诊断，可以明确哪个配置正在生效。
- **VPN 和拨号连接**。部分连接可以单独配置代理。需要时可为配置增加目标连接选择，并为每条连接保存独立的恢复备份。
- **ALL_PROXY**。部分命令行工具支持这个通用变量。若实际工具依赖它，可将其作为可选项，并说明它与按协议变量的优先级由客户端决定。
