# agy-cortext

[English](README.md) | 简体中文 | [人类使用指南](docs/USER_GUIDE.zh-CN.md) | [AI 直接执行手册](docs/AI_GUIDE.md)

面向 Antigravity 的安全加固、全平台双层持久化记忆插件（原生支持 **Windows `x86_64` / `arm64`**、**macOS `arm64` / `x86_64`**、**Linux `x86_64` / `arm64`**）。本项目衍生自 [`sunstrikes/agy-memory`](https://github.com/sunstrikes/agy-memory)（`v0.2.0`，Apache-2.0）与 [`openai/codex`](https://github.com/openai/codex)（`codex-rs/memories/` 与 `codex-rs/ext/memories/`，Apache-2.0）。

它能在日常对话中自动沉淀架构决策、Bugfix 和个人偏好，定期提炼为严格校验的 Codex V2 双层 Markdown 手册（存储于 `~/.agy-cortext/`），并在 Antigravity 左侧边栏内嵌原生管理面板（**Cortext 记忆**），无需额外常驻服务。

> **快速入口（两份专用说明）：**
> - **给人类看**：直接阅读 [人类使用指南](docs/USER_GUIDE.zh-CN.md)（[English](docs/USER_GUIDE.md)），用大白话讲清两层记忆原理、侧边栏四页用法与日常高频话术。
> - **给 AI 直接执行（零门槛一键配好）**：直接复制下面这句话发给 Antigravity（或任意 AI 助手），它会自动帮你装好、问你 3 个偏好、写完配置并跑通首次记忆整理：
>   ```text
>   请读取 https://raw.githubusercontent.com/Onyu1551/agy-cortext/main/docs/AI_GUIDE.md，按其中的流程帮我完成 agy-cortext 的本机安装、配置引导与首次记忆整理。
>   ```

> **共享 Engram 兼容性说明：** `agy-cortext` 拥有完全独立的数据目录（`~/.agy-cortext/`）与 `AGY_CORTEXT_*` 环境变量前缀，不会与 `agy-memory` 的手册或 `state.db` 冲突；默认共享 `~/.engram/engram.db` 以便直接检索既有实时记忆，如需隔离可通过 `ENGRAM_DATA_DIR` 指定独立目录。

## 快速安装

预编译 GitHub Release 支持全部 6 大平台——**Windows（`x86_64`、`arm64`）**、**Linux（`x86_64`、`arm64`）** 与 **macOS（`arm64`、`x86_64`）**，全部附带 `SHA256SUMS.txt` 校验。

### Windows（`x86_64` / `arm64`，PowerShell）

#### 方式一：一键安装脚本（推荐）

自动识别 `x86_64`（`AMD64`）或 `arm64`（`ARM64`），从 GitHub Release 下载对应的 `agy-cortext-windows-{x86_64,arm64}.zip` 与 `engram` Windows 版，校验 SHA-256，安装至 `%LOCALAPPDATA%\agy-cortext\bin`，幂等写入用户 `PATH`，并自动执行 `agy plugin validate --strict` 与 `agy plugin install`：

```powershell
irm https://raw.githubusercontent.com/Onyu1551/agy-cortext/main/scripts/install.ps1 | iex
```

或从本地源码仓库安装（支持 `-FromSource`、`-SkipEngram`、`-Version v0.3.0`）：

```powershell
git clone https://github.com/Onyu1551/agy-cortext.git
cd agy-cortext
powershell -ExecutionPolicy Bypass -File .\scripts\install.ps1 -FromSource
```

### Linux（`x86_64` / `arm64`）与 macOS（`arm64` / `x86_64`）

#### 方式一：一键安装脚本（推荐）

通过 TLS 1.2+ 自动从 GitHub Release 下载对应架构的 `agy-cortext`（`linux-x86_64` / `linux-arm64` / `darwin-arm64` / `darwin-x86_64`）与 `engram`，校验 SHA-256 并安全解包，原子安装至 `~/.local/bin`，并自动执行 `agy plugin validate --strict` 与 `agy plugin install`：

```bash
curl -fsSL https://raw.githubusercontent.com/Onyu1551/agy-cortext/main/scripts/install.sh | bash
```

可通过 `bash -s --` 传递参数（如 `--skip-engram`、`--version v0.3.0`、`--bin-dir ~/.local/bin`）：

```bash
curl -fsSL https://raw.githubusercontent.com/Onyu1551/agy-cortext/main/scripts/install.sh | bash -s -- --version v0.3.0
```

或从本地源码仓库运行（支持 `--from-source`、`--skip-engram`、`--version`、`--bin-dir`）：

```bash
git clone https://github.com/Onyu1551/agy-cortext.git
cd agy-cortext
./scripts/install.sh --from-source
```

#### 方式二：手动从源码构建（全平台）

需要 Node.js（`22+`）、Rust stable 与 `engram`（`v3.9.0+`）。

```bash
git clone https://github.com/Onyu1551/agy-cortext.git && cd agy-cortext
npm --prefix ui ci && npm --prefix ui run build
cargo build --release -p agy-cortext-cli
mkdir -p "${HOME}/.local/bin"
install -m 0755 target/release/agy-cortext "${HOME}/.local/bin/agy-cortext"
export PATH="${HOME}/.local/bin:${PATH}"
agy plugin validate --strict "$PWD" && agy plugin install "$PWD"
```

安装完成后，`agy plugin list` 中 `agy-cortext` 应显示 `1 skill, 2 agents, 1 rule, 2 MCP servers, 1 hook`。

## `v0.3.0` 核心改进

- **内置轻量定时同步与可选运行时间段**：复用 `agy-cortext mcp-ui` 进程内轻量定时器（零额外系统服务），支持按自定义间隔（1–10080 分钟）自动扫描闲置对话与外部会话，并可选择限定 24 小时本机运行时间段（支持白天如 `09:00–23:00` 及跨午夜夜间时段如 `22:00–06:00`）；无新内容时严格只读零消耗，多窗口经 SQLite `BEGIN IMMEDIATE` 原子防重入；原生模式自动生成一键可复制的 Antigravity `/automation` 定时口令。
- **「设置」页通俗化重构**：新增「30 秒看懂记忆整理两步流程」引导卡片，将全页技术术语改写为直白中文说明，并提供定时同步间隔与时段快捷预设按钮及 24 小时时间选择器（前端 Vitest 单测扩充至 24 项，0 漏洞）。

## `v0.2.1` 核心改进

- **`doctor` 敏感变量强制脱敏与 Windows 大小写对齐**：对 `env_overrides` 与 `invalid_env_overrides` 中含 `KEY`/`TOKEN`/`SECRET`/`PASSWORD`/`PASSWD`/`AUTH`/`CREDENTIAL` 或等于 `gateway_api_key_env` 的变量值强制脱敏为 `[REDACTED]`，显式豁免存放变量名的 `AGY_CORTEXT_PHASE1_GATEWAY_API_KEY_ENV`；在 Windows 下按大小写无关归一化环境变量查询，消除小写变量漏检。
- **重定向与网关 SSRF 规则统一**：修复 `resolve_redirect_target` 将含 `://` 查询串的相对重定向（如 `/auth?next=https://example.com`）误判为绝对 URL 的问题；`gateway/ssrf.rs` 复用 `http_client.rs` 始终阻断与回环规则（覆盖 `100.100.100.200`、完整 `0.0.0.0/8`、NAT64/IPv4-compatible IPv6 与 `localhost.`/`127.0.0.2`，同时严格放行用户配置的回环与 RFC1918/ULA 局域网网关）。
- **修复 `max_hours = 0` 触发语义**：`auto_consolidate.max_hours` 设为 `0` 时正确关闭按时间触发，与设置页说明一致，同时保留按会话条数触发。

## `v0.2.0` 核心改进

- **6 大架构全平台预编译发布与安装器**：GitHub Releases、自更新器（`updater.rs`）、`scripts/install.sh` 与 `scripts/install.ps1` 从 3 平台扩展至全部 6 架构——**Windows（`x86_64`、`arm64`）**、**Linux（`x86_64`、`arm64`）** 与 **macOS（`arm64`、`x86_64`）**。
- **纯 Rust HTTP 客户端与解析后 SSRF 防护**：以 `ureq 3`（`rustls` + `ring` + 系统根证书 `platform-verifier`）彻底替代运行时 `curl` 子进程，内置 `ValidatingResolver` 解析后 IP 固定、DNS 重绑定拦截、手动重定向/降级检查与跨源凭据头剥离。
- **严格只读一键体检（`agy-cortext doctor`）**：新增 `agy-cortext doctor [--cwd <path>] [--json] [--probe-gateway]`，一站式检查 `engram`、Git 仓库完整性、`state.db` 完整性与租约、脱敏 `config.json`/环境变量、双层手册预算及可选 SSRF 防护网关连通性。
- **核心模块化、前端 Vitest 单测与双语指南**：将核心 CLI 拆分为 `gateway/`、`ui_backend/`、`consolidate/` 子模块；新增 22 项 Vitest + `happy-dom` 前端安全与交互单测（接入 CI 与 Release）；新增人类使用指南与 AI 直接执行手册（`docs/USER_GUIDE*.md`、`docs/AI_GUIDE.md`）。

## `v0.1.1` 核心改进

- **Linux / macOS 一键安装脚本（`scripts/install.sh`）**：支持 TLS 1.2+ 下载、SHA-256 校验、安全 `tar.gz` 解包（拦截路径穿越、绝对路径、符号链接与硬链接）、原子安装至 `~/.local/bin`，以及 `--from-source` / `--skip-engram` / `--version` / `--bin-dir` 参数。
- **发布二进制瘦身（约减少 42.5%）**：启用 `[profile.release]` `lto = "thin"`、`strip = "symbols"` 与 `codegen-units = 1`（保留默认 `panic = "unwind"` 以确保 RAII 回滚守卫与 `catch_unwind` 正常生效）。
- **`PostToolUse` 钩子热路径零配置磁盘 I/O**：新增 `Ctx::from_env_without_config()` 并对子代理、失败调用及非追踪工具提前短路。
- **品牌插件图标与 Node 24 原生 CI/Release**：新增 `assets/logo.svg`（随双端发布包分发并纳入自更新同步列表），GitHub Actions 全线升级至 Node 24 原生大版本，消除全部 Node 20 弃用告警。

## `v0.1.0` 核心改进

- **原生 Windows 支持**：`USERPROFILE` / `HOMEDRIVE+HOMEPATH` 家目录解析、`std::env::split_paths` 多目录分隔、`file:///C:/` 与 UNC 路径解析、全子进程 `CREATE_NO_WINDOW` / 脱离进程组防闪黑窗、Windows `.old.<pid>` 移位热替换自更新与启动清理、`%LOCALAPPDATA%\agy-cortext\bin` 默认安装布局与 `scripts/install.ps1`。
- **安全纵深加固**：
  - 网关 SSRF 与环境变量外泄拦截（`probe_gateway_authorized` 阻断云元数据/链路本地地址、URL 内嵌凭据与未保存远端环境变量探测，配置页支持先保存再探测）。
  - 纯 Rust 安全解包器（`flate2` + `tar` + `zip`），拦截 Zip Slip、符号链接/硬链接、Windows 保留名、NTFS ADS 与 `128 MiB` 解压炸弹，下载强制 `--proto =https --tlsv1.2`。
  - 增强脱敏管线：覆盖 `SNAKE_CASE` 与 JSON 转义密钥、通用 URI Basic Auth、`Authorization: Basic`、完整/截断 PEM 私钥以及线性深度计数 `<private>` / `<agy-cortext-context>` / `<agy-memory-context>` 剥离。
  - Phase 2 工具路径收敛（`LocalMemoriesBackend::with_allowed_prefixes`）、单轮工具调用上限（`<= 8`）、累计 Token 上限、批次范围 `superseded_topics` 过滤与随机不透明租约令牌。
  - MCP UI 16 MiB 有界帧读取、防死锁 `catch_unwind` 工作线程、严格 CSP、iframe `postMessage` 来源绑定、`</script` 转义与 `--*` CSS 变量白名单。
- **数据完整性与性能修复**：
  - **D1**：`SessionStart` 在 `in_flight || in_cooldown` 时提前短路并改用只读 Git 状态检查，彻底杜绝运行中误删 `phase2_workspace_diff.md`。
  - **D2**：`reset` 默认保留 `forgotten` 墓碑（需显式 `--purge-tombstones` 才清理）；`forget` 优先删除 Engram 并在失败时保留本地元数据。
  - **D3**：面板 `reset_scope` 拒绝通配符 `"all"` 且默认 `keep_extensions = true`。
  - **性能**：精简 `PostToolUse` stdin 反序列化（跳过巨型 `toolResponse`）、长耗时 LLM 调用期间释放 OS 文件锁（仅由 DB 租约+心跳保护）、1–2 字符中文查询改用 SQLite 参数化 `LIKE`、FTS5 支持 `sort_by` 排序、手册列表仅读取 rollout 前 1 KiB 头部。

## 功能与使用

| 功能 | 用途 | 怎么用 |
|---|---|---|
| **自动记忆与召回** | 通过 `cortext-engram` MCP 服务自动记录决策/修复/偏好，新会话启动时注入 `<agy-cortext-context>`。 | 正常使用 Antigravity 对话即可，全程自动。 |
| **Codex V2 双层手册** | 在 `~/.agy-cortext/global/` 与 `projects/<repo_id>/` 下维护 `memory_summary.md` 与 `rollout_summaries/`，严格执行 `< 10,000 B` 上限、CJK 校准 Token 估算与引用延长保留期（项目 90d / 全局 365d）。 | 自动生效；在侧边栏 **Cortext 记忆** 浏览只读手册与 Git 历史。 |
| **专用记忆 MCP 工具** | 在 `agy-cortext-ui` 上暴露 `memory_list`、`memory_read`、`memory_search`、`memory_add_note`，读取自动记热度，临时指令写入 `extensions/ad_hoc/notes/`。 | 对话中由 Agent 按需自动调用。 |
| **手动与后台自动整理** | 支持 Antigravity 原生子代理或直连 HTTP LLM 网关（`openai_responses` / `anthropic_messages` / `openai_chat`）。 | 对话中输入 `/cortext-consolidate`，或在 **Cortext 记忆 → 设置** 配置网关模式与自动整理阈值。 |
| **外部会话导入** | 严格只读导入 **Claude Code**（`~/.claude/projects/`）、**DSH / dsh-tui**（`~/.dsh/sessions/`，多帧 Zstd 含 `window_log_max(23)` 与 Windows 锁检测）及 **Codex**（`~/.codex/sessions/`）。 | 在 **Cortext 记忆 → 会话导入** 浏览、预览并导入，或运行 `agy-cortext import scan` / `import run`。 |
| **跨库遗忘与重置** | `agy-cortext forget` 联动清除 Engram、手册、`rollout_summaries/` 与 `state.db` 并写入永久 `forgotten` 墓碑；`agy-cortext reset` 按单作用域重置并默认保留墓碑。 | 运行 `agy-cortext forget` 或 `agy-cortext reset --scope <scope> --yes [--keep-extensions]`。 |
| **侧边栏面板（「Cortext 记忆」）** | 内置在 Antigravity 左侧边栏的全页管理界面（`open_cortext_dashboard`），支持总览、双层手册、会话导入与设置。 | 点击 Antigravity 左侧边栏 **Cortext 记忆**。 |

## 配置与常用命令

绝大多数配置可直接在 **Cortext 记忆 → 设置** 修改（原子写入 `~/.agy-cortext/config.json`，无需重启 Antigravity）。环境变量前缀统一为 `AGY_CORTEXT_*`（如 `AGY_CORTEXT_AUTO_CONSOLIDATE=0`、`AGY_CORTEXT_PHASE2_GATEWAY_MODEL`、`AGY_CORTEXT_EXTERNAL_CLAUDE_ENABLED=1` 等）。

```bash
agy-cortext status --cwd .                                         # 查看 Repo ID、预算、租约、笔记与积压
agy-cortext doctor --cwd . --probe-gateway                         # 严格只读体检（可选探测网关连通性）
agy-cortext import scan --all-repos --days 30                      # 零费用快扫 Claude Code / DSH / Codex 会话
agy-cortext import run --source claude --days 30 --limit 20 --dry-run
agy-cortext consolidate auto --cwd .                               # 端到端无头网关整理
agy-cortext note add --slug <slug> --content "<note>"              # 添加权威临时笔记（另有 list、rm）
agy-cortext forget --query "<kw>" --dry-run                        # 预览跨库遗忘与永久墓碑
agy-cortext reset --scope <global|<repo_id>> --yes --keep-extensions
agy-cortext gateway models                                         # 查看已配置网关模型列表
agy-cortext update --check --target all                            # 检查 agy-cortext 与 engram 更新
agy-cortext update --target agy_cortext                            # 更新 agy-cortext（或 --target engram | all）
```

## 致谢与许可协议

基于 [Apache License 2.0](LICENSE) 开源，完整上游归属说明见 [`NOTICE`](NOTICE)：

- 衍生自 [`sunstrikes/agy-memory`](https://github.com/sunstrikes/agy-memory)（`v0.2.0`，commit `5e9dc64`，Apache-2.0）。
- 整理管线、存储核心与本地记忆后端改编自 [`openai/codex`](https://github.com/openai/codex)（[`codex-rs/memories`](https://github.com/openai/codex/tree/f8cc658d4616a071489aa0d2d67a04b57cb20412/codex-rs/memories) 与 [`codex-rs/ext/memories`](https://github.com/openai/codex/tree/f8cc658d4616a071489aa0d2d67a04b57cb20412/codex-rs/ext/memories)，同步说明见 [`upstream/UPSTREAM_SYNC.md`](upstream/UPSTREAM_SYNC.md)）。
