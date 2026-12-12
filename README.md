# WinProxyChange

WinProxyChange 是一款 Windows 代理切换工具。你可以保存多套 HTTP 代理配置，并为当前用户单独切换 Windows 系统代理、命令行代理环境变量，或同时切换两者。

## 下载并运行

打开 [GitHub 发布页](https://github.com/exxxdox/WinProxyChange/releases)，在 **Assets** 中下载 `win-proxy-change.exe`，双击运行。发布版适用于 64 位 Windows（x64）。

## 快速开始

1. 点击左侧「代理配置」旁的「＋ 新建」或按 `Ctrl+N`，填写名称、已有 HTTP 代理的地址和端口。例如本机代理可以填写 `127.0.0.1` 和 `7890`，具体值以你的代理服务为准。按 `Ctrl+S` 可保存配置。
2. 双击已保存的配置即可同时应用到系统代理和环境变量。只想更新其中一项时，单击选中配置，再点击「仅系统代理」或「仅环境变量」。环境变量范围会设置 `HTTP_PROXY`、`HTTPS_PROXY`，并按配置更新 `NO_PROXY`。
3. 在窗口顶部查看两类代理的当前状态。列表中「系统」「环境」标记表示当前设置分别匹配哪套配置，蓝色高亮表示正在查看的配置。已打开的终端或应用可能需要关闭重开，才能读取新的环境变量。

如果部分地址需要直连，Windows 绕过列表用分号分隔，例如 `*.example.test;<local>`。`NO_PROXY` 用逗号分隔，例如 `localhost,127.0.0.1`。应用环境变量时，留空的 `NO_PROXY` 会删除当前用户的旧值。

## 关闭代理与处理异常

- 「关闭代理」关闭 Windows 手动代理。「移除代理」删除当前用户的 `HTTP_PROXY` 和 `HTTPS_PROXY`。「同时停用」执行这两项操作，保留已保存的配置和 `NO_PROXY`。
- 如果应用提示上次切换中断，先检查顶部显示的设置。确认接受现状后，点击「保留当前设置」解除操作限制。
- 如果应用提示环境变量通知失败，点击「重试通知」。

配置保存在当前用户目录下的 `.config/win-proxy-change/state.json`。更多操作细节见[使用说明](docs/usage.md#使用)。

## 许可证

项目源码采用 [MIT 许可证](LICENSE)。
