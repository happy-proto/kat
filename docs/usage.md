# 使用指南

## 目录浏览

终端中直接执行 `kat` 等同于 `kat .`，从当前目录开始浏览，也可以用 `kat path/to/directory` 指定起点。界面只有左右两栏：左侧为当前目录列表，右侧为选中项的预览。目录优先，其余按文件名排序，包含隐藏文件；选中目录时预览它的直接子项，选中文本时复用 kat 的语法高亮和嵌套语言渲染。

左栏按当前目录文件名的实际显示宽度自适应，包含图标和间距；通常至少 16 列，最多 40 列，并且不超过终端宽度的三分之一。短文件名时自动收窄，长文件名不会持续挤占预览区；切换目录、刷新目录和窗口缩放后更新布局。

浏览器使用与源码高亮共享的 Dracula 色板：底部状态栏的完整路径使用前景色，实际缩写的目录和省略符使用浅灰紫色（真彩色下为 `#b8b0d0`，ANSI 下为洋红色），位置与操作提示为青色，分隔线与提示为 Comment 色，目录名与目录图标为紫色加粗；选中行和状态栏使用 Current Line 背景。正文区域沿用终端背景。颜色能力与高亮共用同一次探测，支持 `KAT_COLOR_MODE=ansi`、`KAT_COLOR_MODE=none` 和 `NO_COLOR`；无彩色时仍保留选中标记和反色反馈。

左侧列表和右侧目录预览默认显示 Nerd Font 图标，按文件名、扩展名区分文件类型；Cargo 文件使用 Rust 图标，未知文件使用通用文件图标。图标映射由 `devicons` 依赖维护，其颜色统一映射到 Dracula 色板。终端需内置 Nerd Font 支持，或配置 `Symbols Nerd Font` fallback；字体显示方框时可以先使用 `kat --icons=never`，恢复纯文件名列表。`--icons=always` 为默认值；图标仅作用于目录列表，不改变文件或管道的内容输出。

| 按键 | 操作 |
| --- | --- |
| `j/k`、`↓/↑` | 选择下一项 / 上一项 |
| `l`、`→`、`Enter` | 在 kat 内进入目录，或全屏查看文件；筛选输入中首次 Enter 只提交筛选词，再次 Enter 打开选中项 |
| `h`、`←` | 返回上级目录，并选中刚离开的目录 |
| `o` | 退出 kat 并让 shell 进入选中目录；对文件不生效（需 shell 集成） |
| `O` | 退出 kat 并让 shell 进入当前正在浏览的目录（需 shell 集成） |
| `/` | 输入文件名模糊筛选，按 fzf V2 匹配度排序并高亮命中字符 |
| `g/G`、Home/End | 选择第一项 / 最后一项 |
| PageUp/PageDown | 按列表可见高度翻页 |
| `R` | 重新读取目录和当前预览，尽量保留选中项 |
| `q` | 退出浏览；全文阅读中则返回目录 |
| Esc | 清空文件名筛选；未筛选时退出浏览；全文阅读中返回目录 |
| `Ctrl+C` | 退出整个会话 |

全文阅读与目录浏览共用一行 Dracula 底部状态栏：左侧显示当前目录或文件路径，右侧显示位置及操作提示，顶部直接显示正文。按 `/` 编辑搜索或筛选词时，左侧暂时隐藏路径并显示 `/{query}`，右侧显示操作提示及目录筛选命中数；提交或取消输入后恢复路径。输入优先占用可用宽度，空间不足时先裁去右侧提示；输入本身过长时保留 `/` 和查询末尾，不拆分中文或 emoji 字素。home 目录前缀缩写为 `~`；路径过长时，从左向右将远端祖先目录缩为首个字符（隐藏目录保留开头的点），尽量完整保留末尾名称及其直接父目录；仍放不下时将祖先折叠为 `…`，最后才省略末尾名称的中间部分并尽量保留扩展名。只有实际缩写的文字换色，斜杠和完整目录保持原色；无彩色模式在缩写名后加 `…`。窗口放大后恢复完整路径，空间不足时裁去后面的操作提示。阅读界面保留下面的滚动、搜索和刷新操作；从目录进入后，普通模式下 `h`、`←`、`q` 或 Esc 返回目录，并保留选择和列表位置；直接打开文件时 `q` 退出程序。搜索输入中的 `h` 仍是搜索文字。图片在预览区内等比缩放，`Enter`、`l` 或 `→` 可全屏查看，`h`、`←` 或 `q` 返回；终端没有可用图片协议时显示图片信息。浏览模式下图片尺寸受当前区域约束，使用 contain 缩放；直接打开图片时仍使用原有图片选项。

文件名筛选只作用于当前目录的条目，输入时实时更新列表与右侧预览，底部显示命中数 / 总数。命中字符使用 Dracula 黄色和下划线显示；无彩色模式保留下划线。支持 fzf 查询语法和智能大小写：小写查询忽略大小写，含大写字母时区分大小写。输入中上下方向键选择结果，Backspace 按完整字符删除，`Ctrl+U` 清空输入。首次 Enter 只提交筛选词并回到列表，之后可以用 `j/k` 继续选择，再按 Enter 或 `l/→` 打开选中项。Esc 清空筛选；没有匹配时提交后仍保留空结果。全文阅读后返回仍保留筛选，可以按 `/` 继续编辑或 Esc 清空；进入子目录或上级目录时清空筛选，`R` 刷新保留筛选。全文阅读中的 `/` 仍搜索文件内容。

空目录、读取失败和二进制文件会显示提示；设备、socket、FIFO 等特殊文件不会被读取。自动预览最多读取 8 MiB，超过限制时按 `Enter` 或 `l/→` 显式打开完整文件。窗口过小时显示提示，放大后恢复两栏。

目录浏览要求 stdin 和 stdout 都是终端，且一次只接受一个目录。`cat file | kat` 自动读取标准输入，`kat --stdin` 显式读取标准输入；该参数与文件路径互斥。终端中手工输入内容后按 `Ctrl+D` 结束输入并开始阅读。文件的非交互输出与 debug 模式保持原有行为。

> **Breaking change** 交互终端中的无参数 `kat` 改为浏览当前目录；显式读取 stdin 请使用 `kat --stdin`。`-` 不再表示 stdin，而是普通文件路径。无参数管道输入不受影响。

### 在退出后切换 shell 目录

fish 用户执行一次：

```bash
kat --install-shell-integration fish
```

这会安装自动加载的 `kat` 函数。之后直接运行 `kat`，选中目录按 `o`，退出后 shell 就位于该目录；按 `O` 则切换到当前正在浏览的目录，不受选中项和文件名筛选影响。普通 `q` 退出保留原来的工作目录。比如在项目根选中 `workers/` 后按 `o`，就回到该目录里的 shell 提示符。

Bash / Zsh 用户可执行 `kat --install-shell-integration bash` 或 `kat --install-shell-integration zsh`，再从 shell 配置中 source 命令输出的脚本路径。安装不会覆盖已有的自定义 `kat` 函数文件；`command kat` 可以绕过包装函数运行二进制。

切换目录由父 shell 的包装函数执行，终端已有的 shell 集成负责更新工作目录报告。OSC 7 本身不能替父 shell 执行 `cd`。三种 shell 都会保留 kat 的退出状态，并清理临时目录选择文件。

## 文本与图片

日常使用：

```bash
kat path/to/file
```

直接在支持 inline image 的终端里展示图片：

```bash
kat path/to/image.png
```

kat 会自动选择 iTerm2 inline image、Kitty Graphics 或 Sixel。在 macOS 和 Linux 的终端里，直接打开图片、运行 `--debug-image` 或首次在目录中预览图片时，kat 会主动探测，优先使用终端应答，必要时参考环境提示。这样即使 SSH 没有传递 `TERM_PROGRAM`，也能识别应答的终端。

直接打开图片仍会在输出后退出，`--debug-image` 也是一次性命令。探测响应和键盘共用终端输入流，探测期间提前键入的下一条命令可能有部分字符被 kat 读走。需要保留 shell 预输入时，可用 `KAT_IMAGE_PROTOCOL=iterm2|kitty|sixel|none` 显式选择协议并跳过探测，也可用 `KAT_DISABLE_TERMINAL_QUERIES=1` 让自动选择只参考环境提示。

当前图片识别覆盖 PNG、JPEG、GIF、WebP、TIFF、BMP、ICO、QOI、PNM、Farbfeld、HDR、DDS、SVG 和 AVIF。
图片默认会按当前终端宽度和约 80% 终端高度做等比缩放；可用 `--image-width`、`--image-height` 或 `--image-fit=original` 覆盖。
透明图片默认保留透明通道；如果终端协议对透明支持不理想，可用 `--image-background=black|white|checker` 先合成背景。
如果 stdout 不是 TTY，或者当前终端没有可用图片协议，`kat` 会输出图片尺寸、格式和原因说明；可用 `--debug-image` 查看图片检测、EXIF orientation、目标尺寸和协议选择的 JSON。

## 终端重启后恢复阅读

`kat --line 42 src/main.rs` 从第 42 行开始阅读。行号从 1 开始，按源码行计算，长行自动换行不增加行号。超出文件长度时定位到最后一行。该选项只接受一个文件，重定向输出仍包含全文。

当终端提供有效的 `OSC7577_TOKEN` 时，kat 通过 [OSC 7577](https://www.superlogical.com/rex/docs/build/program-resume) 报告恢复命令。终端可以保存命令中的绝对路径和行号。kat 不写本地会话文件。查看敏感路径时可用 `kat --no-resume 文件` 禁用上报。

- 进入目录时报告 `kat 目录`，选中项和筛选词不随重启恢复。
- 进入全文时报告 `kat --line N 文件`。顶部源码行稳定 3 秒后才更新，期间重启可能回到上一次上报的位置。重启后从该行开头读起，使用默认显示选项。
- 多文件阅读只恢复顶部所在的文件。从目录进入全文后重启也会独立打开该文件，返回目录后则重新报告目录。
- 主动退出 kat 会清除记录。stdin、非交互输出、调试模式和直接输出图片均不上报。

### Rex 信任规则

底栏提示 `Rex: run kat --rex-config` 时，运行 `kat --rex-config` 可打印按程序名 `kat` 匹配的 Lua 规则。命令只写标准输出，不需要安装 Rex，也不会修改任何配置。输出允许恢复**所有本地路径**，包括根目录。只想允许特定目录时，请使用下方的手动示例。

输出是独立的 Lua 代码。可以直接复制到 Rex 的 `init.lua`，也可以在入口文件所在目录中单独保存。运行 `rex keymap --json` 查看 `config.path` 可确认服务实际使用的入口。

```bash
kat --rex-config > kat.lua
rex config check kat.lua
```

重定向会覆盖同名文件。Rex 不会自动加载这个文件。需要启用时，在同目录的入口里添加 `require("kat")`，不要同时粘贴同一份规则。检查入口配置后运行 `rex config reload`，再打开 kat。kat 仍上报可执行文件的绝对路径。Rex 校验上报路径与运行中的程序是否相符。同名的其他安装也可匹配，改名的软链接可能无法匹配。要限定安装位置，请使用下方的绝对路径规则。

kat 在 Rex 提供 `REX_BLOCK` 和绝对路径 `REX_BIN_DIR` 时，使用该目录的 Rex CLI 在后台查询。每个进程只检查首次上报的目录和首次上报的文件。后续切换路径可能改变信任结果，翻页不会重复查询。CLI 不可用、请求失败或记录不匹配时不提示，正常上报不受影响。没有提示也不能保证恢复成功。

Rex 需要显式允许恢复命令。可在 `~/.config/rex/init.lua` 中加入以下[信任规则](https://www.superlogical.com/rex/docs/customize/resume-rules#adding-a-rule)，将两个绝对路径改成自己的 kat 可执行文件和允许恢复的目录范围。

```lua
local kat = "/Users/me/.cargo/bin/kat"
local project = rex.match.under("/Users/me/Code")
rex.set("resume.trust.kat", {
  command = { kat, "--line", rex.match.id, project },
})
rex.set("resume.trust.katdir", {
  command = { kat, project },
})
```

`under` 匹配指定目录下的路径，不包括目录本身。可用 `rex block call -b <block-id> program_resume_records` 查看记录的 `command`、`trusted` 和 `chosen`。只重启 Rex 客户端时，原进程仍由服务端持有。重启服务端才会用到恢复命令。

## 阅读与搜索

TTY 下的普通渲染输出统一进入内建 alternate-screen viewer，从文件开头开始显示，并按终端宽度展开后的 display row 滚动；窗口大小变化时会按新宽度重新布局源码，同时尽量保持顶部源位置不变。viewer 支持 `j/k`、方向键、`Space`/`b` 与 PageUp/PageDown 整页滚动、`Ctrl+D`/`Ctrl+U` 半页滚动、Home/End、`/` 普通文本搜索、`n/N` 前后匹配和 `q` 退出。`kat` 不再启动外部 `PAGER`，也不再提供 `--paging` 开关。stdout 不是 TTY 时仍直接输出完整内容，适合 pipe/redirect。

viewer 普通模式下按 `R` 可重新读取所有打开的文本文件。状态栏会区分 `Reloaded: changed`（内容有变化）、`Reloaded: unchanged`（内容未变）和 `Reload failed`（失败）；提示显示约 3 秒后自动恢复正常状态栏，导航或搜索操作也可提前清除提示。刷新会尽量保持阅读位置并重建搜索匹配；任一文件读取失败时保留整份旧内容，可再次按 `R` 重试。stdin 内容保留首次读取的快照，不会重新读取。

在支持 OSC 8 的终端里，Markdown URL 这类有明确 URI 语义的片段默认会输出可点击超链接。可用 `--hyperlinks=auto|always|never` 或 `KAT_HYPERLINKS=auto|always|never` 覆盖；检测不到语言而走纯文本透传时不会额外注入超链接。

## 调试与版本

查看当前文件在 `kat` 内部各阶段的耗时：

```bash
kat --debug-timing path/to/file >/dev/null
```

查看当前构建的版本与构建元信息：

```bash
kat --version
```

## Shell 补全

安装 shell completion 到用户目录：

```bash
kat --install-completion bash
kat --install-completion fish
kat --install-completion zsh
```

默认安装位置（若设置了 XDG 目录变量，会优先使用对应 XDG 路径）：

- `bash`：`~/.local/share/bash-completion/completions/kat`
- `fish`：`~/.config/fish/completions/kat.fish`
- `zsh`：`~/.local/share/zsh/site-functions/_kat`

如果你更想手动启用，也可以继续直接 source 动态补全脚本：

```bash
echo 'source <(COMPLETE=bash kat)' >> ~/.bashrc
echo 'source <(COMPLETE=zsh kat)' >> ~/.zshrc
echo 'COMPLETE=fish kat | source' >> ~/.config/fish/completions/kat.fish
```

