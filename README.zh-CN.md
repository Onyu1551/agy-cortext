<p align="center">
  <img src="assets/logo.svg" alt="agy-cortext 图标" width="84" />
</p>

<h1 align="center">agy-cortext</h1>

<p align="center">
  <strong>好看、好用、面向多 Agent 用户的本地持久化记忆层。</strong>
</p>

<p align="center">
  <a href="README.md">English</a> | 简体中文 | <a href="docs/USER_GUIDE.zh-CN.md">人类使用指南</a> | <a href="docs/AI_GUIDE.md">AI 直接执行手册</a> | <a href="docs/BENCHMARKS.zh-CN.md">基准评测报告</a>
</p>

<p align="center">
  <img src="https://img.shields.io/badge/platform-win%20%7C%20macOS%20%7C%20linux%20(x64%20%2F%20arm64)-0ea5e9" alt="支持 6 大平台" />
  <img src="https://img.shields.io/badge/daemon-零常驻服务-22c55e" alt="零常驻服务" />
  <img src="https://img.shields.io/badge/storage-纯本地存储-6366f1" alt="纯本地存储" />
  <img src="https://img.shields.io/badge/license-Apache--2.0-64748b" alt="Apache-2.0" />
</p>

`agy-cortext` 为 Antigravity（以及可导入的 Claude Code / DSH / Codex 历史）准备了两本纯本地笔记本：**Engram SQLite FTS5** 即时便签 + **Codex V2** 严格控长的双层 Markdown 手册（存储于 `~/.agy-cortext/`），并在左侧边栏内嵌原生管理面板（**Cortext 记忆**），无需额外常驻服务。

---

## 为什么要装它？先看真实实测数字

以下全部数据均直接取自仓库内可复现的原始结果文件（[`builtin.json`](benchmarks/results/builtin.json) 与 [`live-e2e-report.json`](benchmarks/results/live-e2e-report.json)，完整方法与明细见 **[`docs/BENCHMARKS.zh-CN.md`](docs/BENCHMARKS.zh-CN.md)**）：

| 大家最关心的问题 | 实测结果（`agy-cortext v0.3.0`） | 大白话解读 |
|---|---|---|
| **Token 节省** | **主对话旗舰模型 `-51.7%`**（100 轮 `217.5k` vs `450.0k`） | 若连同每 `5` 轮一次的后台轻量整理一并计入：**Gateway Scoped Patch 全口径 `432.2k`（`-4.0%`，`4.6` 轮回本）**；原生模式全口径 `461.5k`（`+2.6%`）。保守假设无记忆每轮重读 `4,500` tok（Part 2 实测人工速查手册 `4,460` tok）。 |
| **1,000 次对话找回率** | **`100.0%` Hit@5**（冷记忆 `>30d` `100.0%`、1–2 字短中文 `100.0%`） | 对比 `codex-v2`（30 天 / 64 条上限）：Hit@5 `73.5%`、冷记忆 `0.0%`、短中文 `83.3%`；对比无 `LIKE` 回退的纯 FTS5 trigram：短中文 `0.0%`。 |
| **跨项目隔离防串台** | **`0.0%` 泄漏与 `0.0%` Prompt 外部暴露** | 对比 `codex-v2`：两大旗舰模型上 Prompt 外部暴露率均为 `100.0%`（Gemini Neon 回答泄漏率 `0.0%`；Claude Opus 5.5 原样复述外部配置，泄漏率 **`100.0%`**）。 |
| **对比原版 `agy-memory v0.2.0`** | **召回准确率持平（`100.0%`）**，热路径更快：**`2.31×`** `PostToolUse`、**`2.83×`** 头部扫描、**`1.11×` / `1.25×`** 短中文 UI 搜索（1k / 10k 行） | 用 SQLite 参数化 `LIKE LIMIT 25`（仅返回 `3` 行，避免全表加载进内存）替代 `load_all_observations`，并补齐 6 架构 Windows 原生支持、`ureq 3` SSRF 防护、`doctor` 体检与定时同步。 |

> **真实旗舰模型端到端实测（24 道中英双语题 × 3 组对照，零插件 `bench-clean` 隔离代理）：**
> - **`Gemini Neon (High)`（`gemini-4-neon-high`）：** **`16.7%` → `100.0%`**（`24/24`，高于 `codex-v2` 的 `62.5%`），上下文 Token 比 `codex-v2` 少 **`-41.7%`**（`2,040` vs `3,498`），暴露与泄漏均为 **`0.0%`**。
> - **`Claude Opus 5.5 (High)`（`claude-opus-5-5-high`）：** **`16.7%` → `100.0%`**（`24/24`，高于 `codex-v2` 的 `45.8%`），上下文 Token 比 `codex-v2` 少 **`-41.3%`**（`3,142` vs `5,351`），暴露与泄漏均为 **`0.0%`**。
> - *[`models.example.json`](benchmarks/live-e2e/models.example.json) 已内置 `GPT-6.3` 与 `Astra` 可插拔 HTTP 模板（本轮暂未运行）。*

<p align="center">
  <img src="assets/benchmarks/token-savings.svg" alt="1 到 100 轮对话累计 Token 节省曲线" width="100%" />
  <br />
  <sub><em>1–100 轮账本：主对话旗舰 Token 稳定省 <strong>51.7%</strong>；同时透明展示计入每 5 轮后台整理的全口径曲线。</em></sub>
</p>

<p align="center">
  <img src="assets/benchmarks/recall-and-isolation.svg" alt="1,000 条记忆召回、冷记忆、短中文、跨项目隔离与热路径加速" width="100%" />
  <br />
  <sub><em>1,000 条记忆召回与跨项目隔离，以及对比原版 <code>agy-memory v0.2.0</code> 的 Layer 6 热路径加速。</em></sub>
</p>

<p align="center">
  <img src="assets/benchmarks/multi-model-e2e.svg" alt="真实多模型端到端准确率、跨项目泄漏率与上下文 Token" width="100%" />
  <br />
  <sub><em><code>Gemini Neon (High)</code> 与 <code>Claude Opus 5.5 (High)</code> 中英双语实测——完整方法与原始问答摘录见 <a href="docs/BENCHMARKS.zh-CN.md">docs/BENCHMARKS.zh-CN.md</a>。</em></sub>
</p>

一条命令在本地复现 Part 1 离线基准：

```bash
cargo run --release -p memory-bench -- --scales 1000,10000 --queries-per-scale 120 --include-engram-cli --out-json benchmarks/results/builtin.json
```

---

## 快速入口与一键安装

> **两份专用说明：**
> - **给人类看**：直接阅读 [人类使用指南](docs/USER_GUIDE.zh-CN.md)（[English](docs/USER_GUIDE.md)），用大白话讲清两层记忆原理、侧边栏四页用法与日常高频话术。
> - **给 AI 直接执行（零门槛一键配好）**：直接复制下面这句话发给 Antigravity（或任意 AI 助手），它会自动帮你装好、问你 3 个偏好、写完配置并跑通首次记忆整理：
>   ```text
>   请读取 https://raw.githubusercontent.com/Onyu1551/agy-cortext/main/docs/AI_GUIDE.md，按其中的流程帮我完成 agy-cortext 的本机安装、配置引导与首次记忆整理。
>   ```

预编译 GitHub Release 支持全部 6 大平台——**Windows（`x86_64`、`arm64`）**、**Linux（`x86_64`、`arm64`）** 与 **macOS（`arm64`、`x86_64`）**，全部附带 `SHA256SUMS.txt` 校验。

### Windows（`x86_64` / `arm64`，PowerShell）

```powershell
irm https://raw.githubusercontent.com/Onyu1551/agy-cortext/main/scripts/install.ps1 | iex
```

或从本地源码仓库安装（支持 `-FromSource`、`-SkipEngram`、`-Version v0.3.1`）：

```powershell
git clone https://github.com/Onyu1551/agy-cortext.git
cd agy-cortext
powershell -ExecutionPolicy Bypass -File .\scripts\install.ps1 -FromSource
```

### Linux（`x86_64` / `arm64`）与 macOS（`arm64` / `x86_64`）

```bash
curl -fsSL https://raw.githubusercontent.com/Onyu1551/agy-cortext/main/scripts/install.sh | bash
```

可通过 `bash -s --` 传递参数（如 `--skip-engram`、`--version v0.3.1`、`--bin-dir ~/.local/bin`）：

```bash
curl -fsSL https://raw.githubusercontent.com/Onyu1551/agy-cortext/main/scripts/install.sh | bash -s -- --version v0.3.1
```

或从本地源码仓库运行（支持 `--from-source`、`--skip-engram`、`--version`、`--bin-dir`）：

```bash
git clone https://github.com/Onyu1551/agy-cortext.git
cd agy-cortext
./scripts/install.sh --from-source
```

### 手动从源码构建（全平台）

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

安装完成后，**重启一次 Antigravity**。`agy plugin list` 中 `agy-cortext` 应显示 `1 skill, 2 agents, 1 rule, 2 MCP servers, 1 hook`。

---

## 核心功能与日常使用

| 功能 | 用途 | 怎么用 |
|---|---|---|
| **自动记忆与召回** | 通过 `cortext-engram` MCP 服务自动记录决策/修复/偏好，新会话启动时注入 `<agy-cortext-context>`。 | 正常使用 Antigravity 对话即可，全程自动。 |
| **Codex V2 双层手册** | 在 `~/.agy-cortext/global/` 与 `projects/<repo_id>/` 下维护 `memory_summary.md` 与 `rollout_summaries/`，严格执行 `< 10,000 B` 上限、CJK 校准 Token 估算与引用延长保留期（项目 90d / 全局 365d）。 | 自动生效；在侧边栏 **Cortext 记忆** 浏览只读手册与 Git 历史。 |
| **专用记忆 MCP 工具** | 在 `agy-cortext-ui` 上暴露 `memory_list`、`memory_read`、`memory_search`、`memory_add_note`，读取自动记热度，临时指令写入 `extensions/ad_hoc/notes/`。 | 对话中由 Agent 按需自动调用。 |
| **手动与定时自动整理** | 支持 Antigravity 原生子代理或直连 HTTP LLM 网关（`openai_responses` / `anthropic_messages` / `openai_chat`），并内置轻量定时同步定时器。 | 对话中输入 `/cortext-consolidate`，或在 **Cortext 记忆 → 设置** 配置网关模式、定时同步与运行时间段。 |
| **外部会话导入** | 严格只读导入 **Claude Code**（`~/.claude/projects/`）、**DSH / dsh-tui**（`~/.dsh/sessions/`，多帧 Zstd 含 `window_log_max(23)` 与 Windows 锁检测）及 **Codex**（`~/.codex/sessions/`）。 | 在 **Cortext 记忆 → 会话导入** 浏览、预览并导入，或运行 `agy-cortext import scan` / `import run`。 |
| **跨库遗忘与重置** | `agy-cortext forget` 联动清除 Engram、手册、`rollout_summaries/` 与 `state.db` 并写入永久 `forgotten` 墓碑；`agy-cortext reset` 按单作用域重置并默认保留墓碑。 | 运行 `agy-cortext forget` 或 `agy-cortext reset --scope <scope> --yes [--keep-extensions]`。 |
| **侧边栏面板（「Cortext 记忆」）** | 内置在 Antigravity 左侧边栏的全页管理界面（`open_cortext_dashboard`），支持总览、双层手册、会话导入与通俗化设置页。 | 点击 Antigravity 左侧边栏 **Cortext 记忆**。 |

---

## 兼容性与常见问题

**Q：和 `agy-dart` 冲突吗？**  
**完全不冲突，而且高度互补。** `agy-cortext` 负责**跨会话持久化记忆**（双层手册 + Engram 召回），`agy-dart` 负责**会话内的批量检索、编辑与上下文过滤**。两者拥有完全独立的 MCP 服务名（`agy-cortext-ui` / `cortext-engram` vs `agy-dart_*`）、独立数据目录，以及**互不重叠的 `PreToolUse` 钩子匹配规则**（`call_mcp_tool|mcp_.*|engram.*|mem_.*|memory_(list|read|search)` vs `run_command|read_file|view_file`）。`agy-cortext` 的 `PostToolUse` 钩子甚至原生支持在通过 `call_mcp_tool` 调用时追踪 `agy-dart` 的 `fast_read_slices` 与 `fast_batch_search` 记忆召回热度。

**Q：可以和原版 `agy-memory` 同时开着吗？**  
**请不要同时启用。** 虽然 `agy-cortext` 的手册目录（`~/.agy-cortext/`）与环境变量前缀（`AGY_CORTEXT_*`）完全独立，但两者默认共享 `~/.engram/engram.db` 以便直接检索既有实时记忆。启用 `agy-cortext` 前请先禁用或卸载原版 `agy-memory`；如需彻底隔离数据库，可设置 `ENGRAM_DATA_DIR`。

**Q：数据保存在哪？隐私安全吗？**  
100% 纯本地存储在 `~/.agy-cortext/` 与 `~/.engram/engram.db`（零遥测上报）。常见 API Key、Token、Bearer/Basic 鉴权、含凭据 URI、PEM 私钥及 `<private>...</private>` 内容都会在落盘前自动脱敏。随时运行 `agy-cortext doctor --cwd .` 进行严格只读体检。

---

## 路线图（好看 × 好用 × 多 Agent）

- **Milestone 1 ✅ — 公开可复现基准评测、多模型 E2E 与人类友好体验** *（已完成）*：1,000 条与 10,000 行确定性套件、零插件隔离真实多模型评测（`Gemini Neon (High)` & `Claude Opus 5.5 (High)`）、纯标准库 SVG 图表、中英双语评测报告与新版 README。
- **Milestone 2 🔜 — 记忆冲突检测与纠错控制台**：接入 `mem_judge` / `mem_review` 打造可审计的替代链与审核界面，一键核验并纠正过期/冲突记忆。
- **Milestone 3 🔜 — Obsidian 风交互知识图谱与一键 Vault 导出**：在 **Cortext 记忆** 侧边栏内嵌零依赖交互关系图，并支持一键导出 Markdown + 双链 Vault 镜像。
- **Milestone 4 🔜 — 多客户端双向记忆同步**：提供面向 **Claude Code / Codex / Cursor / Antigravity** 的 `client setup`，统一项目映射与共享双层手册。

---

## 版本更新亮点

<details open>
<summary><strong>v0.3.1</strong> — 可复现基准评测、Windows 安装脚本与核心/UI/评测全面加固</summary>

- **Milestone 1 可复现基准评测与新版 README**：1,000 条 4 路确定性基准套件（`memory-bench`，含 Layer 6 热路径与无外部 `engram` 自动内联 SQLite FTS5 回退）、零插件多模型端到端评测（`Gemini Neon (High)` & `Claude Opus 5.5 (High)`）、纯标准库 SVG 图表、中英双语 `docs/BENCHMARKS*.md` 与新版 README。
- **安装脚本、核心与 UI 稳定性加固**：修复 Windows `scripts/install.ps1` 单条目用户 `PATH` 崩毁并补齐参数/HTTPS 校验；修复 FTS5 `global` 过滤与空 `updated_at` 排序、`overview.rs` 超大偏移钳制、手册 `git` 环境隔离/超时及 Engram 优先删除、外部导入 `git_branch` 防误覆盖，以及设置页定时同步隐藏字段保存死锁与剪贴板回退（25 项 Vitest 单测，0 漏洞）。
- **评测套件与三端 CI 加固**：全面加固 `memory-bench`、`benchmarks/live-e2e` 与 `scripts/render_bench_charts.py`，并在三端 CI 新增 Python 单测、SVG 图表一致性与 `memory-bench` release 构建门禁。

</details>

<details>
<summary><strong>v0.3.0</strong> — 内置轻量定时同步、运行时间段与通俗化设置页</summary>

- **内置轻量定时同步与可选运行时间段**：复用 `agy-cortext mcp-ui` 进程内轻量定时器（零额外系统服务），支持按自定义间隔（1–10080 分钟）自动扫描闲置对话与外部会话，支持白天（如 `09:00–23:00`）或跨午夜（如 `22:00–06:00`）24 小时本机时间段，无新内容严格只读零消耗，多窗口 SQLite 原子防重入（`try_claim_periodic_trigger`），原生模式自动生成一键复制的 `/automation` 定时口令。
- **「设置」页通俗化重构**：新增「30 秒看懂记忆整理两步流程」引导卡片，全页术语大白话改写，配备间隔/时段快捷预设与 24 小时时间选择器（24 项 Vitest 前端单测，0 漏洞）。

</details>

<details>
<summary><strong>v0.2.1 – v0.1.0</strong> — 安全纵深加固、6 架构发布、<code>doctor</code> 与原生 Windows 支持</summary>

- **`v0.2.1`**：`doctor` 对敏感 `env_overrides` 强制脱敏（显式豁免 `AGY_CORTEXT_PHASE1_GATEWAY_API_KEY_ENV`，Windows 大小写无关对齐）、修复 `resolve_redirect_target` 对含 `://` 查询串相对重定向的误判、统一 `gateway/ssrf.rs` 与 `http_client.rs` 规则，以及修复 `max_hours = 0` 语义。
- **`v0.2.0`**：6 大架构预编译发布（`windows`/`linux`/`darwin` × `x86_64`/`arm64`）、纯 Rust `ureq 3` 客户端与解析后 IP 固定（`ValidatingResolver`）、严格只读 `agy-cortext doctor`、核心模块化与 22 项 Vitest 单测、双语使用指南（`docs/USER_GUIDE*.md`、`docs/AI_GUIDE.md`）。
- **`v0.1.1`**：Linux/macOS `scripts/install.sh`、发布二进制瘦身约 42.5%（`lto = "thin"`、`strip = "symbols"`、`codegen-units = 1`，保留 `panic = "unwind"`）、`PostToolUse` 零配置 I/O 热路径、`assets/logo.svg` 与 Node 24 原生 CI/Release。
- **`v0.1.0`**：原生 Windows 支持（`CREATE_NO_WINDOW`、`.old.<pid>` 移位自更新、`scripts/install.ps1`）、SSRF 与先保存再探测防护、纯 Rust 安全解包、增强脱敏、Phase 2 路径收敛、MCP UI 16 MiB 帧与 CSP/来源绑定、D1/D2/D3 数据完整性修复、短中文 SQLite 参数化 `LIKE` 与 1 KiB 头部读取。

</details>

完整变更记录见 [`CHANGELOG.md`](CHANGELOG.md)。

---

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

---

## 致谢与许可协议

基于 [Apache License 2.0](LICENSE) 开源，完整上游归属说明见 [`NOTICE`](NOTICE)：

- 衍生自 [`sunstrikes/agy-memory`](https://github.com/sunstrikes/agy-memory)（`v0.2.0`，commit `5e9dc64`，Apache-2.0）。
- 整理管线、存储核心与本地记忆后端改编自 [`openai/codex`](https://github.com/openai/codex)（[`codex-rs/memories`](https://github.com/openai/codex/tree/f8cc658d4616a071489aa0d2d67a04b57cb20412/codex-rs/memories) 与 [`codex-rs/ext/memories`](https://github.com/openai/codex/tree/f8cc658d4616a071489aa0d2d67a04b57cb20412/codex-rs/ext/memories)，同步说明见 [`upstream/UPSTREAM_SYNC.md`](upstream/UPSTREAM_SYNC.md)）。
