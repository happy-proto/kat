# 架构与构建

本文档只记录当前稳定的架构结论、构建策略和已知边界，不再保留按日期展开的实验过程。

## 项目方向

`kat` 的目标是做一个尽可能为更多高价值文件类型提供语法高亮的 `cat` 风格终端查看工具。

当前技术方向已经收敛为：

- 基于 Tree-sitter 做语法识别和高亮；
- 统一使用 kat-parsers 提供的 crate-backed parser，由该仓库管理上游快照、批量同步与压缩产物；
- 用统一 runtime 和 injection 基础设施承接嵌套高亮、方言分发和宿主感知子语言；
- 让 grammar、query、detector 和 build 行为都由仓库内约定直接描述。

## 当前架构结论

### Grammar 资产模型

- `grammars/<name>/` 只保留 query 等 kat 集成资产；grammar 和 scanner 源码由 parser 提供方维护。
- 不提交生成出来的 parser 产物，例如 `parser.c`、`grammar.json`、`node-types.json`。
- `grammars/registry.toml` 是 grammar 注册、parser 来源、构建参数和运行时识别规则的单一事实来源。
- 所有 grammar 均为 crate-backed，底层 parser 统一由 `kat-parsers` 提供。

### 构建模型

- `kat` 直接链接 `kat-parsers` 提供的预生成 parser。Tree-sitter 生成 CLI 和 JavaScript runtime 属于 bundle 的生成环境，主仓库构建和运行均不调用它们。parser 来源与归属约定见 [maintenance.md](maintenance.md)。
- bundle 使用 ABI 15，其它 grammar crate 使用当前 Tree-sitter runtime 支持的 ABI 范围；全量 runtime 加载测试验证每个注册语言的 parser 与 highlights/locals/injections query 兼容性。
- 预编译发布产物不应要求目标系统额外安装 dav1d 动态库；当前 release build 会在 Linux、macOS 和 Windows 上静态链接 dav1d，并在打包前检查平台原生二进制依赖表。
- parser 表的原生紧凑化与 Zstd level 19 压缩统一在 `kat-parsers` 的维护生成阶段完成。消费方直接编译已提交产物，普通构建与发布构建均自动生效，不改写 Cargo 缓存。每种语言通过共享解压模块按需初始化，Rust `OnceLock` 保证并发只初始化一次；解压后仍使用上游 Tree-sitter 的表结构与查表实现，表保留到进程结束。体积与性能取舍见 [binary-size-experiment.md](binary-size-experiment.md)。
- 终端图片依赖由默认启用的 `terminal-images` feature 管理；只消费 `kat` 高亮库接口的项目可关闭默认 feature，避免编译图片解码、SVG 和 Sixel 栈。`kat` 二进制要求该 feature，以保持 CLI 图片行为完整。
- 构建缓存与 CI cache 的具体策略以 workflow 和相关配置为准；这里不重复展开实现级细节。

### 运行时模型

- 高亮运行时基于共享 capture 注册和统一 `HighlightConfiguration` 组装。
- 一份声明式 runtime catalog 同时生成 `RuntimeId` 和 parser/query 资产；`DocumentKind` 持有类型化标识，动态语言名只在入口解析。普通文件名、扩展名和 shebang 按 registry 的声明识别；宿主路径、内容和 profile 的优先级在 detector 中明确表达。语言构造函数、query 与一次性初始化槽共同注册，bundle 使用公开的 `LanguageFn` 导出。每个 runtime 按需初始化和缓存；不同 Rust binding 直接提供各自的构造函数。
- 每份宿主或投影源码只在已注册的语义覆盖或注入能力需要时额外解析 AST，两者共享该树；没有这些能力的 JSON 等文档只执行基础高亮。宿主 resolver 的选择同时决定是否需要 AST，不另维护一份能力名单。基础高亮使用上游 `tree-sitter-highlight`，由它独立持有解析树。两次解析的边界来自公开接口，避免依赖上游私有高亮实现。
- Rust 库与 CLI 共用公开的 `PreparedDocument`：调用方提供 `RenderOptions` 后，可通过 `spans` 获取按原始 UTF-8 字节偏移排列的 Dracula 样式，通过 `background_lines` 获取 kat 布局层计算的嵌套背景，或通过 `render` 获取完整终端输出。CLI 使用终端探测选项；嵌入式查看器提供自身前景、背景色，不触发终端查询。调用方负责将源范围与自身的差异颜色和折行合成。
- 文档检测不再只返回“基础语言名”，而是返回 `document kind`：把底层 grammar/runtime 与文档 profile 分开建模。
- CLI 在文件输入边界将检测路径补全为绝对路径，不解析软链接；首次高亮、debug 输出与 viewer 刷新共享这一检测上下文。底部路径使用 viewer 保存的绝对路径上下文，home 目录前缀缩写为 `~`，宽度不足时仅在显示层进一步压缩组件。库 API 不自动补全路径，路径上下文由调用方提供。
- 嵌套高亮拆成两层：通用的 Tree-sitter query 注入，以及按宿主 / profile 注册的 host resolver。前者继续承接通用 injection 规则，后者负责 `Dockerfile` shell dispatch、GitHub Actions `run` + `shell` / `defaults.run.shell` 分发这类仅靠 query 不够稳定的场景。
- 对少数“结构化文本存在稳定高价值语义、但不适合直接伪装成现成 markup/runtime”的场景，允许在 nested language 层引入 host-owned pseudo-runtime：它不要求自己有独立 Tree-sitter grammar，而是沿 `document kind + source map + visual region` 这条链直接产出稳定语义和渲染 IR。当前 `python_docstring` 已按这条路线承接 `plain` / `reST` / `Google` / `NumPy` docstring profile；PEM 与 OpenPGP ASCII armor 也用同一路线处理文本封装边界、header、base64 body 与 checksum。age ASCII armor 按其 PEM 文本封装复用 `pem` runtime，不新增 grammar；检测要求匹配的 `AGE ENCRYPTED FILE` 边界，`.age` 扩展名本身不作为识别依据。
- 对“模板语法和目标文件语法需要同时成立”的宿主，`analysis` 层允许 host resolver 生成 projection-based injection：宿主模板先保留自己对原文的高亮，再把内容区投影成一份带 source map 的 virtual source 交给目标 runtime。这样像 Nomad `template.destination -> data` 这类场景就可以同时保留 HCL template directive / interpolation 高亮，并把 `data` 主体继续分发到 `python`、`bash`、`hcl` 等目标 runtime，而不是在普通 query 注入和宿主语法之间二选一。
- 模板宿主统一使用 projection-based injection：host resolver 会按模板 AST 顺序保留宿主 `content`、把输出 expression 替换成由目标 runtime 选择的合法占位符，并忽略不产生输出的 control/comment 节点。HTML / XML / YAML / SQL / CSS / JavaScript / CoffeeScript 因而都能解析一份结构连续的 virtual source，同时通过 source map 保留 Jinja / Twig / ERB 等模板语法的原文高亮；不能只拼接离散 `content` 节点，否则任意模板 expression 都可能改变 token 边界或破坏后续宿主结构。各目标 runtime 的占位符策略保留独立入口，后续出现语言特有边界时不需要把特判下沉到通用 projection 或 renderer。
- 对 `ERB` / `EEx` / `JSP` / `ASP` / `ADP` 这类共享 `<% ... %>` AST 的模板宿主，`document kind profile` 现在还承担“内容区最终应进入哪个宿主 runtime”的职责：同一个模板 runtime 可以按 `html` / `xml` / `css` / `javascript` 这类后缀把 `content` 节点继续分发到共享宿主 runtime，而不是为每种宿主复制一套 parser/query。
- 对 shell、Regex、SQL、JSDoc 以及 GitHub Actions expression 这类仅靠 highlights query 难以长期稳定表达局部结构语义的语言 / profile，允许在基础 capture 之后叠加轻量 semantic overlay。
- 共享 runtime 只承接真正共享 AST / 语义模型的语言；像 Protocol Buffers schema (`.proto`) 与 Protocol Buffers text format (`.textproto` / `.pbtxt`) 这种虽然同属一个生态、但语法角色不同的文件类型，应拆成独立 runtime，而不是在同一 grammar 上叠加 profile 特判。
- `.proto` 自定义 option 的通用结构由 proto query 着色；注解字符串内的语言按 AST 上的扩展名和键选择：`google.api.http` 的路径字段由 proto semantic overlay 标记模板变量，`buf.validate.field` / `buf.validate.message` 的 `expression` 值经源码映射注入 CEL runtime。独立 `.cel` 文件也使用这个 runtime；普通 proto 字符串和其他 option 不进入这些子语言。
- Pkl 使用 Apple 上游固定 revision 的预生成 Rust parser，不需要调整 `kat-parsers`。通用 Pkl runtime 承接文档注释中的 Markdown 与 `Regex(...)` 中的字面量；`hk_config` profile 在同一 runtime 上按 step 的命令字段和显式 `shell` 分发子语言。字符串投影按 AST 区分普通片段、转义和插值，解码后的字符保留原始源码范围，动态表达式和 hk 模板用无源码映射的占位符维持子语言结构，因此宿主高亮不会被覆盖。
- SQL 方言、Regex host-aware runtime、模板宿主 profile、Justfile shell dispatch、Dockerfile shell dispatch、GitHub Actions `run`/`shell` dispatch，以及 `python_docstring` 这类 host-owned pseudo-runtime，都建立在这套共享 runtime + document profile + host resolver / custom nested runtime 模型之上。

### 模块职责

- `lib.rs` 只声明模块与公共导出；`api` 提供 CLI 和库的入口及调试输出，`document` 持有可复用的 `PreparedDocument` 和呈现选项。
- `detection` 负责文件、路径和内容检测，`document_kind` 负责 runtime 与 profile 的组合。
- `analysis` 编排高亮、语义与嵌套分析；`injection` 收集递归区域与宿主视觉策略，`projection` 负责虚拟源码及其原文映射。
- `render_data` 定义各阶段共享的数据，`span_ops` 合成源范围上的样式，`timing` 记录阶段耗时。各模块从实际所有者导入，不通过根模块共享私有实现。

源码投影统一使用分段 `SourceMap`：连续原文、解码文本和合成占位符具有不同映射类型。原文段按偏移平移，解码字符映射到完整转义范围，合成段没有原文位置。共享转义解码器返回输入切片内的结束字节位置，由投影统一形成范围，避免不同 helper 对“已消费长度”包含哪些前缀或分隔符产生歧义。映射通过有序段的交集完成，不为每个虚拟 UTF-8 字节分配一个范围；样式和视觉区域都沿用这份映射，不能把未映射位置伪装成源码偏移 0。

阶段计时分别记录基础高亮、额外 AST 解析、语义覆盖、递归注入、嵌套样式合成、layout 和编码。注入阶段扣除子文档已记录的阶段后再合并，因此嵌套工作只计入一次；pipeline 是已测量阶段之和，不是独立的墙钟耗时。源码样式区间保持有序且不重叠，语义覆盖使用区间索引查找父样式。

### 渲染分层

当前渲染链路明确拆成 5 层：

1. `analysis`
   - 负责 document kind 检测、基础 highlight、semantic overlay、injection region 收集。
   - 这一层内部仍保留 detect / highlight / semantic / injections 的细分，不会因为外层抽象而把 parser 与高亮逻辑重新揉平。
   - nested region 的 snapshot 需要保留递归子区域以及各自解析到的 `document kind` / runtime 身份，方便宿主感知注入、方言分发和 runtime 复用直接在 IR 上断言，而不是退回最终 ANSI。
2. `visual`
   - 负责把 analysis 层产物整理成稳定的视觉模型：styled spans、visual regions、`rect_block` / `tight_block` / `transparent` 这些区域结果。
   - Justfile recipe、Markdown fenced code 和其它块级嵌套区域都通过共享的 `rect_block` 原语声明成员；所有成员行由 layout 层共同确定一个矩形边界。
   - visual 层只声明哪些源码片段共同属于一个 block、block 的视觉类型和锚点；最终宽高不是源码行宽或 viewport 宽度的属性，不能在这一层提前固化。
3. `layout`
   - 负责把 visual 层的源码级视觉语义展开成 display-space 布局：wrapped screen rows、cell 列宽、块级 bbox，以及 `rect_block` 在终端显示空间里的覆盖范围。
   - 块级布局顺序固定为“先按当前 viewport 宽度生成 wrapped screen rows，再基于这些视觉行计算 block bbox，最后把背景投影到 bbox 内的每一行”；不能先按未换行源码行计算 padding，再让 terminal 或 viewer 对结果二次折行。
   - 这一层只依赖仓库自己的 `display_geometry` 语义和终端宽度，不直接碰 ANSI，也不直接绑定第三方 terminal API。
4. `render_ops`
   - 负责把视觉模型编译成终端无关的渲染状态流，而不是直接拼 ANSI 字符串。
   - 这层输出的是稳定 IR，适合做 snapshot、回归和跨环境 diff。同一行内相同样式与超链接状态的相邻文本合并为一个运行，状态切换和行边界结束该运行，不按字符分配独立文本对象。编译后的 `DisplayRow` 通过只读访问器暴露文字、宽度与锚点，不能修改元数据后继续编码旧计划。
5. `terminal`
   - 负责终端能力探测、默认颜色查询和最终终端编码 / 输出。
   - 当前 terminal backend 已开始收口到 `termwiz`：默认前景 / 背景颜色通过 `ProbeCapabilities::dynamic_color` 统一查询，避免 render backend 和 OSC probing 分别占用两套 TTY I/O 栈。
   - TTY 下的普通渲染输出统一进入内建 alternate-screen viewer，不再依赖外部 `PAGER`，也不再保留 `--paging` 开关。viewer 持有源码和宽度无关的 visual model，直接消费 `PreparedDocument::display_rows` 返回的文本、display width、源码锚点和逐行 render plan，不解析 ANSI，不重复折行。宽度变化重新执行 layout；高度变化只调整可见切片，导航复用已有行集合。分页、滚动、状态栏计数都使用这份 display rows；状态栏文本本身也通过同一 layout 规则裁到一条显示行，不用字符数近似列宽；搜索在同一源行的连续文本上匹配，再把范围映射到相应 display row，支持跨折行的命中。每行通过明确的光标位置绘制，包括恰好满宽行，不依赖终端自动换行的 pending 状态。每个重新布局后的 display row 都携带稳定的 source id、源行起点和 display column，viewer 用它恢复顶部可见位置并重建搜索匹配。viewer 从文件开头开始显示，并按 `less` 语义提供 `Space`/`b` 与 PageUp/PageDown 整页滚动、`Ctrl+D`/`Ctrl+U` 半页滚动以及普通文本搜索；stdout 不是 TTY 时仍直接输出完整 ANSI 文本，方便 pipe / redirect。
   - viewer 在普通模式下通过 `R` 重新读取文件：首次读取保存原始字节的进程内 hash 和长度，刷新时比较新指纹；未变化的文件复用 visual model，有变化的文件重新检测和分析。所有文件的新模型准备成功后才一起替换，失败保留旧快照和指纹。刷新复用首次准备时的终端呈现配置，不在输入循环里再次探测终端颜色；stdin segment 保持首次快照。刷新后恢复顶部源位置并重建搜索匹配，状态栏区分有变化、无变化和失败；提示基于单调时钟计时约 3 秒，输入循环在空闲读取超时时检查到期并恢复正常状态栏，导航或搜索操作也可提前清除提示，连续刷新重新计时。
   - OSC 7577 由 CLI 的 `resume` 模块在交互循环内上报。阅读器用顶部行的源码锚点索引计算段内行号，`ViewerDocument` 将标题映射到后续文件，恢复入口 `--line` 复用锚点定位。切换路径立即报告，同一文件内按源码行防抖 3 秒。仅主动退出发送 clear，析构只注销信号监听，终端中断时保留最近记录。
   - Rex 信任诊断独立放在 `resume/rex`。OSC 7577 没有信任回执，首次成功写出目录或文件报告后才异步查询对应 pane。按 PID、进程名、命令形态和路径匹配当前记录，依据 `trusted` 和 `untrusted_reason` 提示，`chosen` 本身不代表已获信任。查询结果只影响底栏提示，原始响应可能含敏感参数，不写日志。
   - viewer 输入通过持久的 termwiz `InputParser` 解析为事件，再按顺序交给普通导航或搜索模式。读取边界不等于按键边界：转义序列和 UTF-8 字符可以跨读取，单次读取也可以包含多个按键。刷新事件之后的按键继续针对更新后的文档执行，不丢弃同一次读取中的后续事件。Unix 下沿用 raw mode 的约 100 ms 空闲读取超时来消解单独 ESC；完整方向键不会触发退出或取消搜索，滚动到边界也不会退出。
   - `browser` 负责目录列表、选中项与两栏界面；TTY 下无路径参数时从当前目录开始，管道输入仍交给 stdin 阅读。目录浏览与全文阅读共用一份 `TerminalSession` 和持久的 `InputParser`，切换视图不重复进入 alternate screen、不丢弃同批按键。全文阅读复用 `PagerView` 的滚动、搜索、源码锚点与刷新；预览使用同一 `ViewerDocument` 和 layout 生成的 display rows，以右栏宽度布局后逐行定位绘制，不截取 ANSI。终端颜色在浏览会话开始时探测一次。自动预览限制读取量，特殊文件不读，完整读取由 `l` / 右方向键显式触发；图片复用 terminal image 链路并受预览区域宽高约束，Kitty 图片使用独立 id 在切换与退出时清理。
   - CLI 使用 `--stdin` 显式选择标准输入并跳过目录浏览，该参数与路径互斥；无路径的管道输入仍自动读取 stdin。位置参数始终表示真实路径，`-` 没有特殊输入语义。
   - OSC 8 超链接按“分析 / 视觉层保留 URI 语义，`render_ops` 生成终端无关 link state，terminal 编码层最终输出控制序列”的方式接入；纯文本透传和 debug 输出不注入超链接。
   - 图片文件输入是独立的 terminal image 短路路径：`kat image.png` 这类用法不进入语法高亮链路，也不进入 pager，而是按 iTerm2 inline image、Kitty graphics 或 Sixel 这类终端图片协议直接输出。Unix 上直接打开图片、运行图片诊断和首次在目录浏览器预览图片都复用主动探测。Primary DA 同时报告 Sixel 能力和结束探测，结果在进程内复用。目录浏览器把探测期间读到的按键交回原有输入解析器。直接打开图片或运行图片诊断时，探测期间读到的按键会被丢弃，因为短命令无法将它们可移植地交还给父 shell。显式选择图片协议可以跳过探测。SVG 会先通过现成 SVG renderer 栅格化成 bitmap，再复用同一条 terminal image 输出链路。图片默认按当前终端宽度和约 80% 终端高度等比缩放；显式尺寸、透明背景合成和 EXIF orientation 处理都由 CLI 图片参数传入 terminal image 层处理。stdout 不是 TTY 或终端图片协议不可用时，图片路径会退化为可读的图片信息输出；`--debug-image` 提供图片检测、目标尺寸和协议选择的稳定 JSON 出口。

### 视觉与终端约定

- 左栏的期望宽度按同一 entry label（包含选择标记、图标及间距）的 display width 计算，在读取或刷新目录时缓存；绘制时限制在终端宽度的三分之一以内，最多 40 列，通常至少 16 列。文件选择只复用缓存，窗口变化只重新约束列宽并按新右栏宽度布局预览，不在每次按键时遍历整个目录测量文件名。

- 目录浏览与全文查看的公共 chrome 集中在 `ui_theme.rs`，与源码高亮共享 `DraculaColor` 色板和准备文档时选定的 `ColorMode`。两种视图只保留一行底部状态栏，左侧显示当前目录或文件路径，右侧显示位置、提示和操作快捷键；搜索或筛选编辑期间，左侧用 `/{query}` 替换路径，右侧保留辅助提示及筛选计数，结束编辑后恢复路径。输入按显示列宽优先占用状态栏空间，过长时保留 `/` 和完整字素组成的查询末尾，不使用路径缩写规则；正文从屏幕第一行开始，使用其余显示行。home 目录前缀按路径组件匹配并缩写为 `~`；完整路径及分隔符使用 Foreground 色；只有实际缩写的名称和省略符使用 UI 专用浅灰紫色（`#b8b0d0`，ANSI 映射为 Magenta），无彩色模式为首字母缩写追加 `…`。空间不足时从左到右缩写远端祖先目录，先保护最后两级，再将祖先折叠为 `…`；极窄时优先保留末尾名称，必要时在中间省略并保留扩展名。压缩按原始路径和当前可用列宽重新计算，保留 grapheme 边界，不扫描文件系统寻找唯一前缀；右侧优先保留状态开头、裁去后面的快捷键提示；翻页与半页滚动按正文可见高度计算。状态栏、选中行使用 Current Line 底色；目录名、图标、分隔线与提示按角色着色。目录专属的 entry 样式在 `browser/style.rs`，目录预览持有结构化 entry，复用左栏的图标与名称绘制，不把 ANSI 拼进纯文本。图标由 `devicons` 依赖提供并在读取目录时解析、缓存，预留两格图标位置和一格间距；裁切与补齐均使用 layout 的 display width。`--icons=never` 关闭两栏图标，颜色能力不足时沿用 ANSI / 无彩色降级。
- `PagerView` 的退出上下文区分直接文件打开与目录内查看：前者退出进程，后者返回目录；后者仅在普通模式把 `h` / 左方向键当作返回操作，不干扰搜索输入。目录中的 `l` / 右方向键 / Enter 导航或查看；筛选输入中的 Enter 仅结束编辑并保留查询，之后的 Enter 才执行导航或查看。`o` 仅对选中目录生效，`O` 使用当前浏览目录，两者通过 `--cwd-file` 交回目标路径后退出。`shell/` 下的 Bash / Zsh / fish 包装函数读取路径并在父 shell 执行 cd；普通退出不写路径，临时文件由包装函数清理。`--install-shell-integration` 显式安装包装函数，已有非 kat 管理的函数文件不覆盖；不尝试用 OSC 改变父进程目录。
- `browser/filter` 使用 `norm::FzfV2` 对当前目录条目的显示名称评分并取得 UTF-8 命中区间；空查询保留目录优先的名称顺序，非空查询按距离排序，同分保持原顺序。筛选结果通过索引引用原条目，选择、预览和打开操作共用这份结果；查询编辑时才重建匹配，显示宽度仍来自完整目录。绘制层按 grapheme 边界高亮命中区间，宽度与裁剪继续由 layout 负责。输入筛选与正常导航分离，避免查询字符被解释为打开或退出命令。

- 注入区域的视觉策略默认由 runtime 统一推导；块级区域和行内片段走不同的默认视觉模型。
- 与终端显示列宽相关的逻辑统一收口到 `display_geometry` 模块；显示宽度、前缀列位置、ANSI 剥离以及后续 tab stop 策略都必须通过这层抽象处理，不允许在 visual / render / test 里直接用 `len()`、字节差值或 `chars().count()` 近似显示宽度。
- `display_geometry` 内部显式区分 `ByteOffset` 与 `DisplayColumn`：前者只代表源码 UTF-8 偏移，后者只代表终端显示列。新的几何逻辑应优先沿用这两个类型，而不是继续把裸 `usize` 当作双重语义容器。
- `visual` / `layout` / `render_ops` 仍然保留源码 byte offset 作为文本切片边界，但几何决策必须在 `layout` 层完成。
- `RectBlock` 是跨语言、跨宿主复用的统一矩形块契约，不是 Markdown YAML frontmatter 特例。Markdown YAML/TOML frontmatter、fenced code、docstring 和其它矩形 nested region 只负责在 visual 层声明 block 成员；它们进入 layout 后使用同一套几何规则。
- `RectBlock` 先让成员文本按当前 viewport 宽度贪心换行：当前视觉行只有在下一个 grapheme 放不下时才结束。随后以所有成员视觉行中最宽一行的 display width 作为 block 宽度，以成员视觉行从第一行到最后一行的完整跨度作为 block 高度；每条短行的背景只补到这个共享 block 右边界，而不是补到 viewport 右边界。只有最宽行恰好占满 viewport 时，block 才会恰好表现为全宽。
- 同一个 `RectBlock` 必须形成一个统一 bbox，不能让 wrapped continuation row、短行或 delimiter 各自计算不同的背景右边界。Markdown frontmatter 的开始 / 结束 delimiter 属于同一个 frontmatter block；fenced code 的 fence 是否属于背景则由 visual block 成员关系决定，但 bbox 计算规则不变。
- Justfile recipe 内部即使包含更深的 shell 缩进，背景仍使用成员行共同的最左、最右显示列，避免每行左边界形成阶梯。
- terminal resize 会使 wrapped rows 和所有 block bbox 同时失效；viewer 必须从宽度无关的 visual model 重新执行 layout。宽→窄→宽后的文本换行、block 宽高和背景范围必须与直接以最终宽度打开时一致。
- `display_geometry` 当前内建统一的 Unicode 宽度规则，并把 tab stop 作为仓库级策略集中定义；如果未来要支持不同 terminal profile 或 East Asian 宽度策略，也应继续在这层扩展，而不是把特殊逻辑散落回各个语言 / 渲染分支里。
- 由 terminal 编码的 ANSI 状态不参与行数和列宽计算。源码中的控制字符是文本输入，不是终端指令：tab 展开为显示空格，CRLF 作为换行，其余 C0 / DEL 用可见控制符号呈现，C1 用替代字符呈现；普通零宽 Unicode 文本保留。源码的合法空白行保留；最终换行符只结束前一行，不凭空增加一行。零宽文本仍是文本，render plan 必须保留其内容和零列宽，不能强制按一列推进。
- 从 `layout` 开始，终端显示文本默认进入 display-space 语义：像 tab 这类会影响显示列、但不应继续交给 terminal 自行解释的控制字符，要先按仓库级 `display_geometry` 规则展开成稳定的显示文本，再进入 `render_ops` / `terminal`。layout 按展开后的显示 grapheme 折行，tab 的各个空格可以分别进入相邻显示行，并共享原始 tab 的源码字节范围。最终 terminal 输出优先保证显示几何一致性，而不是逐字节保留原始控制字符。
- 主题系统按 capture 语义落色，不依赖“当前来自哪一层语言”这种渲染期上下文。
- 终端默认颜色查询不再由 `theme` 直接触发，而是通过 `terminal` 层能力探测统一接入；当前实现通过 `termwiz` 的 dynamic color probe 同时查询 OSC 10 / OSC 11，再在仓库内统一派生 nested region tint。
- OSC 8 hyperlink 只来自高亮链路里已经确认的 URI 语义；URL 安全过滤集中在 terminal 层，默认只接受 `http://` / `https://` 目标，不对纯文本透传做全局 URL regex 改写。
- `kat` 现在提供稳定 JSON debug 出口：`--debug-analysis`、`--debug-visual`、`--debug-layout`、`--debug-render-ops`、`--debug-terminal`，分别覆盖 analysis、visual、display-space layout、render IR 和 terminal 编码层。
- 测试策略默认用 Ghostty E2E 锁住用户可见的 CLI / 终端行为；只有目标本身是 `analysis` / `visual` / `layout` / `render_ops` 这类 debug contract，或真实终端难以稳定观察时，才直接断言对应稳定 IR。
- Ghostty E2E 的 Rust bindings 按固定 Git revision 集成，bindings 与其构建脚本固定的 Ghostty C API 源码配套升级，所需 Zig 版本由根 `mise.toml` 管理；该依赖只在可选的 `ghostty-e2e` feature 中启用。终端实例通过尺寸初始化，再显式设置 scrollback 限制。
- Ghostty 构建通过仓库级 Zig 包装入口对明确的依赖下载网络错误做有限退避重试，保留诊断和最终退出码；编译、校验或未知错误直接失败，不重跑整个 Cargo 测试任务。

## 维护约定

- grammar 与 query 默认分开治理：grammar 源文件按上游 revision 快照管理，query 按仓库内集成资产独立演进。
- 具体同步和归属约定见 [maintenance.md](maintenance.md)。

### 文档分工

- 对外概览放在根 [README.md](../README.md)。
- 当前支持现状统一放在 [language-coverage.md](language-coverage.md)。
- 未完成事项统一放在 [roadmap.md](roadmap.md)。
- 仓库维护约定见 [maintenance.md](maintenance.md)。
- 测试样例约定见 [test-assets.md](test-assets.md)。

## 已知边界

- mise 配置使用 TOML runtime 下的 `mise_config` profile，通过宿主 resolver 提取任务命令，不新增 grammar。字符串经 TOML 解码后投影到子语言，转义保留原始 UTF-8 映射；Tera 插值、控制块和注释以 unmapped placeholder 隔离，保留外层 TOML 样式。解释器只根据当前文件里的 shebang、task/template 的 `shell` 和 `task_config.shell` 静态选择，不运行 mise、不求值模板、不读取其它配置文件或本机环境。

- 大多数注入目标都需要是仓库里已注册并构建的 runtime；少数 host-owned pseudo-runtime（例如 `python_docstring`）是例外，它们不依赖独立 parser，而是直接复用 host 提取和仓库内语义层。
- 无扩展名内容检测目前仍是有限启发式，不是完整内容识别系统。
- 部分共享 grammar 的表达能力仍然限制了 query 可细化的上限，例如 SQL、Regex、JSDoc 一类场景。
- 如果未来再次出现需要在主仓库内保留 vendored parser 生成链路的语言，应优先先证明外部 parser bundle 或公开 crate 路线都不可行，再接受这类额外构建成本。
