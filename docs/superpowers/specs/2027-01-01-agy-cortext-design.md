# `agy-cortext` 设计文档（v0.1.0）

> **目标仓库**：`https://github.com/Onyu1551/agy-cortext`（**Public** 公开仓库，本地路径：`f:\work\agy-cortext`）
> **衍生溯源**：基于 [`sunstrikes/agy-memory`](https://github.com/sunstrikes/agy-memory) `v0.2.0`（`5e9dc64`，Apache-2.0）与 [`openai/codex`](https://github.com/openai/codex) `codex-rs/memories/` + `codex-rs/ext/memories/`（`f8cc658d`，Apache-2.0）
> **发布目标**：全量完成 P0 + P1 改造并通过本地 Windows 与 GitHub Actions 三平台（Linux / macOS / Windows）CI 后，打 `v0.1.0` tag 自动发布预编译 Release。

---

## 1. 定位与目标（Why & Intent）

打造一款以 **`agy-cortext`**（cortex + text）命名的、**安全加固、Windows/macOS/Linux 一等公民、零常驻守护进程**的 Antigravity 双层持久化记忆插件。

上游 `agy-memory v0.2.0` 奠定了优秀的双层架构（Codex V2 Markdown 手册 + Engram SQLite FTS5 + 内嵌 MCP UI 侧边栏 + 外部会话导入），但深度审计暴露出多处严重安全漏洞、Windows 全链路阻断、数据破坏竞态以及性能与 UI 缺陷。`agy-cortext v0.1.0` 将在不破坏零常驻架构和 Apache-2.0 溯源的前提下，一次性解决全部 **P0 + P1** 问题，作为独立优化版发布至 `Onyu1551/agy-cortext`。

---

## 2. 品牌、命名空间与合规规范

### 2.1 Apache-2.0 合规
- 保留根目录 Apache-2.0 `LICENSE`（保留原有 `openai/codex` 致谢段落）。
- 新增顶层 `NOTICE` 文件，清晰标明对 `sunstrikes/agy-memory`（`v0.2.0` / `5e9dc64`）与 `openai/codex`（`f8cc658d`）的衍生关系与原仓库链接。
- 在 `README.md`、`README.zh-CN.md` 和 `CHANGELOG.md` 中醒目记录所有安全加固、跨平台改造与功能修复。
- 保留 `crates/codex-memory-core` crate 名称与 `upstream/UPSTREAM_SYNC.md`、`upstream/codex-sync.json`，便于未来继续追踪 `openai/codex` 上游演进。

### 2.2 命名空间映射

| 组件 | 上游 `agy-memory` | 新版 `agy-cortext` |
|---|---|---|
| GitHub 仓库 / 更新源 | `sunstrikes/agy-memory` | `Onyu1551/agy-cortext`（Public） |
| CLI Crate 与二进制 | `agy-memory-cli` -> `agy-memory` | `agy-cortext-cli` -> `agy-cortext`（Windows: `agy-cortext.exe`） |
| 插件名 (`plugin.json`) | `agy-memory` | `agy-cortext`（`displayName`: `agy-cortext`） |
| 手册数据目录与锁 | `~/.agy-memory/` / `~/.agy-memory.lock` | `~/.agy-cortext/` / `~/.agy-cortext.lock` |
| Engram 冷记忆库 | `~/.engram/engram.db` | **共享 `~/.engram/engram.db`**（与独立 `engram` 互通；文档明示不要与原版 `agy-memory` 同时启用） |
| 环境变量前缀 | `AGY_MEMORY_*` | `AGY_CORTEXT_*`（如 `AGY_CORTEXT_HOME`、`AGY_CORTEXT_BRAIN_DIRS` 等） |
| 启动上下文 XML 标签 | `<agy-memory-context>` | `<agy-cortext-context>`（脱敏器同时剥离 `<agy-cortext-context>` 与历史 `<agy-memory-context>` 防循环注入） |
| MCP 服务器名 (`mcp_config.json`) | `engram`, `memory-ui` | `agy-cortext-engram`, `agy-cortext-ui`（按 Antigravity 规范加插件前缀） |
| Hook 配置键 (`hooks.json`) | `agy-memory` | `agy-cortext`（移除硬编码第三方 `mcp_agy-fast_*`） |
| 内置子代理 | `agy-memory-phase1-extractor` / `phase2-consolidator` | `agy-cortext-phase1-extractor` / `agy-cortext-phase2-consolidator` |
| Skill / 斜杠命令 | `consolidate-memory` (`/consolidate-memory`) | `cortext-consolidate` (`/cortext-consolidate`) |
| 侧边栏面板入口 | `open_memory_dashboard`（标题「记忆」） | `open_cortext_dashboard`（标题「Cortext 记忆」） |
| `plugin.json` 字段 | 含无效 `$schema`/`license`/`keywords` | 仅保留 Antigravity 官方字段：`name`、`displayName`、`version`、`description`、`author`、`homepage`、`repository`、`suggestedPrompts` |

---

## 3. 技术方案对比与选型（Approaches）

| 方案 | 概述 | 取舍 | 决策 |
|---|---|---|---|
| **A. 独立优化仓库，P0+P1 优先落地，P2 留作 v0.2.0** | 从 `sunstrikes/agy-memory@5e9dc64` 干净初始化 `Onyu1551/agy-cortext`，完成品牌隔离与 Apache-2.0 `NOTICE`，一次性修复全部 P0 + P1 问题并在三平台 CI 验证后发布 `v0.1.0`；大文件模块化拆分与 `ureq` 替换 `curl` 留作 `v0.2.0`。 | 改动聚焦、测试回归风险可控，能最快交付安全且 Windows 一等公民的稳定 `v0.1.0`。 | **选定** |
| **B. 直接 GitHub Fork 并沿用原名** | 保留 `agy-memory` 名字与目录。 | 易于 merge 上游，但违背改名独立发布的诉求且与原版插件/全局 `engram` 命名冲突。 | 排除 |
| **C. P0 + P1 + P2 一步到位大重构** | 同时做 P0/P1 修复 + 拆 5 个 3k–6k 行大文件 + `ureq` 替换 `curl` + 重写 `memory-bench`。 | 终态最整洁，但单次改动横跨近 4 万行代码，调试与 E2E 回归成本陡增，拖慢首版发布。 | 延期至 `v0.2.0` |

---

## 4. `v0.1.0` 完整改造范围（P0 + P1）

### 4.1 P0 安全加固
1. **封堵 `probe_gateway` / `ui_fetch_gateway_models` 环境变量外泄与 SSRF**：
   - `config.rs` 放宽保存校验：允许在 `gateway_model` 为空时先保存 `gateway_url` + `gateway_api_key_env`（仅在 `backend == "gateway"` 真正执行整理时要求 `gateway_model` 非空）。
   - `gateway.rs` / `ui_backend.rs` 严格鉴权：`probe_gateway` 校验 `is_valid_env_var_name`；对于非回环地址，**只允许携带已持久化在 `config.json` 中的 `gateway_api_key_env` 且目标 URL 必须匹配已保存的 `gateway_url`**（避免任意 MCP 调用方传入未知 URL + 任意环境变量外泄进程密钥）；拒绝 URL 中的 `user:pass@` 内嵌凭证。
   - **SSRF 目标过滤**：拒绝云元数据与链路本地地址（`169.254.0.0/16`、`fe80::/10`、`metadata.google.internal`），保留用户显式配置并保存的回环地址与内网 RFC1918 网关（如局域网 `http://192.168.x.x:8241`）。
   - `curl` 调用追加 `--proto =http,https --proto-redir =http,https -g --`，并流式限制响应体字节上限（16 MiB），错误脱敏对任意长度非空 key 均生效。
   - 前端配置页配合调整：修改远程 `gateway_url` 或 `gateway_api_key_env` 后点击「拉取模型」时，先自动保存连接字段（或提示先保存），再探测 `/v1/models`。
2. **修复核心脱敏器 `redact.rs`**：
   - 修正 `CREDENTIAL_ASSIGN_RE` 的前置词边界，确保 `DB_PASSWORD=`、`POSTGRES_PASSWORD=`、`JWT_SECRET=`、`GITHUB_TOKEN=`、`AWS_SECRET_ACCESS_KEY=` 等 `SNAKE_CASE` 环境变量与 JSON 键完整脱敏。
   - 用线性深度计数标签扫描器替代 `<private>` 与 `<agy-cortext-context>` / `<agy-memory-context>` 的非贪婪正则：支持嵌套标签、保证幂等性、且将截断/未闭合的 `<private>` 脱敏至文末。
   - 支持引号内转义字符（`\"`、`\'`）；扩展 `URL_BASIC_AUTH_RE` 覆盖任意 scheme（`postgres://`、`redis://`、`mysql://`、`mongodb+srv://`、`amqp://`、`sftp://` 及空用户名 `https://:tok@host`）；新增 `Authorization: Basic` 与截断/PGP PEM 私钥块；收紧 `is_safe_placeholder_value` 与 `is_member_access_identifier`。
3. **封堵符号链接逃逸与运行时敏感文件暴露**：
   - 所有 `symlink_metadata(root)` 调用前先剥离尾部路径分隔符（防 POSIX/Windows 尾部斜杠绕过 `lstat`）。
   - `remove_ad_hoc_note`、`sync_rollout_summaries`、`ensure_scope_layout`、`ensure_default_gitignore` 逐级验证父目录与目标文件均非符号链接。
   - `is_own_valid_git_repo` 与 `remove_memory_symlinks` 强制 `root/.git` 为真实非符号链接目录（拦截指向外部仓库的 `.git` 符号链接或 `gitdir:` 文件）。
   - `restore_summary_snapshots` 与 `.git` 清理统一处理 Windows `is_symlink_dir()`。
   - `validate_consolidation_workspace_strict` 改用 `MemoryScope` 枚举（消除 `projects/global` 碰撞）并对 `repo_id`/`extra_scopes` 做路径穿越校验。
   - `LocalMemoriesBackend` 屏蔽运行时/配置文件（`config.json`、`state.db*`、`update-state.json`、`phase2_workspace_diff.md`、`*.lock`），并在所有路径/段校验器中拒绝 Windows 保留设备名（`CON`/`NUL`/`PRN`/`AUX`/`COM1-9`/`LPT1-9`）及 NTFS ADS（`:`）。
4. **更新器供应链与回滚安全 (`updater.rs`)**：
   - 引入纯 Rust `flate2` + `tar` + `zip` crate 替代外部 `tar`/`unzip`/`powershell Expand-Archive`；逐条校验归档项，拒绝 `..`、绝对路径、盘符前缀、符号链接、硬链接及设备节点；落盘后校验 `!is_symlink()`。
   - 强制 `curl --proto =https --proto-redir =https --tlsv1.2 --`（仅 `#[cfg(test)]` 允许 HTTP 测试桩），流式截断响应体上限，不跨重定向携带 `Authorization`。
   - 用 `tempfile::Builder`（`0700`）替代可预测的 `/tmp` `ScratchDir`；备份失败时向上传播错误（不再 `.ok()` 静默吞掉导致回滚误删原文件）；`verify_observed_tag` 绑定 `SHA256SUMS.txt` 的 SHA-256；`update-state.json` 改用唯一临时文件原子落盘。

### 4.2 P0 Windows 一等公民支持
1. **路径与环境解析 (`config.rs` 等)**：
   - 主目录解析按 `HOME` -> `USERPROFILE` -> `HOMEDRIVE+HOMEPATH` 回退（彻底消除 `/root` 回退）；`AGY_CORTEXT_BRAIN_DIRS` 改用 `std::env::split_paths`；`expand_tilde` 支持 `~\`；校验 `AGY_CORTEXT_UPDATE_REPO` 格式；`config.json` 唯一临时文件写入且 Unix 设 `0o600`。
2. **平台无关插件清单与 Windows 安装器**：
   - 根目录与所有发布包中的 `hooks.json` / `mcp_config.json` 使用平台无关可执行名（`agy-cortext`、`engram`），由 `PATH` 解析（不再硬编码 `/usr/local/bin/*`）。
   - 提供 `scripts/install.ps1`：默认从 GitHub Releases 下载并校验 SHA-256 安装 `agy-cortext.exe` 与 `Gentleman-Programming/engram` 的 `engram.exe` 到 `%LOCALAPPDATA%\agy-cortext\bin`、自动写入用户 `PATH`、并执行 `agy plugin validate --strict` + `agy plugin install`；同时支持 `-FromSource` 本地构建安装与 `-SkipEngram` 开关。
   - Windows `engram.exe` 查找顺序：`ENGRAM_BIN` -> `PATH` -> `%LOCALAPPDATA%\agy-cortext\bin\engram.exe` -> `%USERPROFILE%\.local\bin\engram.exe`。
3. **Windows 自更新与子进程保护**：
   - `updater.rs` 在 Windows 下对运行中 `.exe` 执行 move-aside 替换（`foo.exe` -> `foo.exe.old.<pid>`，再 `rename` 新文件到 `foo.exe`，启动时清理残留 `.old.*`）。
   - `engram.rs` 在 `#[cfg(windows)]` 将 `MAX_CONTENT_BYTES` 收紧至 `24 KiB`（远低于 `CreateProcessW` 32 KiB 限制），为 `engram_save` 加上超时与 `CREATE_NO_WINDOW`。
   - 所有后台/辅助子进程在 Windows 上统一设置 `CREATE_NO_WINDOW | CREATE_NEW_PROCESS_GROUP`，在 Unix 上设置 `process_group(0)`。
   - 补齐 Windows 路径与锁适配：`hooks.rs` 修复 `file:///C:/...`、大小写不敏感前缀与 PowerShell 读命令分词；`transcript.rs` 与 `external_sessions/mod.rs` 识别 Windows 盘符路径提示、`parent().is_none()` 根判断及 UNC URI；`claude_code.rs` 支持 `C--` 项目目录反编码；`dsh.rs` `session.lock` 遇 `ERROR_SHARING_VIOLATION` 时 fail-closed；`repo_id.rs` 识别 Windows 本地路径 remote、剥离 `\\?\` 前缀并统一大小写、停止将 GitHub 纯数字组织名误判为 SCP 端口。
4. **CI 与 Release 闭环**：
   - `.github/workflows/ci.yml` 增加 `windows-latest` 矩阵（覆盖 UI 构建、`cargo test --workspace`、`cargo clippy -- -D warnings`、Release 编译）。
   - `.github/workflows/release.yml` 产出 `agy-cortext-{linux-x86_64.tar.gz,darwin-arm64.tar.gz,windows-x86_64.zip}` 与 `SHA256SUMS.txt`。

### 4.3 P0 数据完整性修复
- **D1**：`evaluate_auto_consolidate_for_repo` 在 `in_flight || in_cooldown` 时立即短路；只读脏检查改用纯 `git status --porcelain=v1` 函数，绝不删除 `phase2_workspace_diff.md`、也不计算完整 unified diff。
- **D2**：`reset_sessions_for_scope` 默认保留 `status = 'forgotten'` 墓碑（除非显式 `--purge-tombstones`），并禁止 `upsert_session`/`set_session_status` 覆盖 `forgotten`。
- **D3**：`ui_backend::mutate_handbook("reset_scope")` 拒绝 `"all"` 通配符，默认 `keep_extensions = true`，弹窗明确说明清理范围仅限 `consolidated/<scope>/*`，且 `ok` 准确反映 `engram_errors == 0`。

### 4.4 P1 性能、并发、协议、外部导入与前端修复
- **SQLite 与 Hook 热路径**：`StateDb::open` 首步检查 `PRAGMA user_version`，已是最新版则跳过全部 54+ 条迁移 SQL；多语句变更包进事务；`fail_run` 禁止覆写 `finished` 记录；`hooks.rs` 用精简结构体反序列化 stdin 跳过 `toolResponse`、`PreToolUse` 不读 `Ctx::from_env()`、移除 `hooks.rs` 中对 `memory_read` 的重复热度计数、为 `EngramReader` 传 `HOOK_DB_TIMEOUT_MS`、`spawn_background_update` 加 `#[cfg(test)]`。
- **MCP 服务器稳健性 (`mcp_ui.rs`)**：强制 16 MiB 帧/行上限与任意顺序多 header 解析；为 off-thread worker 增加 RAII `InFlightGuard` + `catch_unwind` 防 panic 永久死锁；将 `ui_apply_update`、`ui_scan_external_sessions`、`ui_get_handbooks`、批量 `ui_mutate_memory` 下放至工作线程池；Windows 下 `ui_restart_server` 诚实返回 `ok: false` 提示重连，并用文件大小+mtime 检测二进制陈旧状态。
- **UI 后端与前端**：
  - `ui_backend.rs`：1–2 字查询（含双字中文词）改用参数化 SQLite `LIKE ... LIMIT/OFFSET`，消除全表正文加载；FTS5 检索支持 `sort_by`；`get_handbooks` 仅读取 rollout 前 1 KB 头部；`load_state_snapshot` 遇锁错误不再返回全零假数据；`mutate_memory` 增加工作区锁与活跃租约校验。
  - `ui/src/tabs/import.ts` + `styles.css`：将表格类名对齐设计系统（`.table-scroll`/`.data-table`/`.clickable-row`/`.selected-row`/`.cell-title-wrap`/`.cell-sub`/`.cell-time`）并补全 `.row-title-btn`/`.empty-desc`。
  - `ui/src/api.ts`：首次收到有效 `ui/initialize` 响应时动态钉住非 `"null"` 的 `event.origin`（仅 `"null"` 沙箱 `srcdoc` 回退 `'*'`），强制 `applyHostStyleVariables` 仅接受 `--*` 自定义属性并拒绝危险 CSS 值。
  - `ui/src/main.ts` / `overview.ts` / `config.ts` / `package.json` / `vite.config.ts`：补齐请求序号防乱序、筛选/翻页时清空 `selectedIds`、修复 `lastCorpusKey` 缓存键、给 `loadOps` 错误轮询加指数退避上限、清理 4 个未使用 npm 依赖、修复 `vite.config.ts` 中 `</script>` 转义与缩进正则风险。
- **整理管线、网关、Zstd 与 Core 正确性**：
  - `zstd_util.rs`：修复单帧截断误标 `whole: true` 的 Bug；全部解码器设 `window_log_max(23)`；多帧 fallback 跨帧保留未完整行；`external_sessions/mod.rs` 先判 `is_non_project_dir` 再 `find_git_root`；`external_session_cache` 加 `parser_version`；`transcript.rs` 修复单目录 fail-closed。
  - `gateway.rs` & `phase1_output.rs`：补齐 Anthropic `thinking` 400 降级与合规 `max_tokens`/流式处理、OpenAI Chat `max_completion_tokens` 降级与数组型 `message.content`、OpenAI Responses `reasoning` 回放与无类型 SSE `error` 解析、`phase1_output_schema()` 补齐 `required: ["global_raw_memory"]`；Windows `curl.exe` 通过 stdin/安全路径规避非 ASCII 用户名路径问题并启动时清扫残留临时文件。
  - `consolidate.rs` & `prompts.rs`：将 Phase 2 `LocalMemoriesBackend` 限制在 `<target_scope>/**`、`extensions/**` 与只读 `global/memory_summary.md`；限制单轮工具调用数与总 token 预算；限制 `superseded_topics` 仅覆盖当前批次键；`render_placeholders` 改为单遍扫描；`memory_summary.md` 改为临时文件原子写入；`consolidate auto` 缩短 OS 文件锁持有区间（长耗时 LLM 阶段仅持随机 `owner_token` DB 租约 + 心跳）；消除 `run_phase2` 中 `.expect()` 锁中毒 panic；修复 `clip_utf8_bytes` 后缀超界。
  - `workspace.rs` / `storage.rs` / `selection.rs` / `control.rs`：统一 `git_cmd` 清除 `GIT_DIR`/`GIT_WORK_TREE`/`GIT_INDEX_FILE` 并注入 `-c core.autocrlf=false -c core.quotepath=false -c commit.gpgsign=false -c core.longpaths=true -c core.symlinks=false`；`reset_git_repository` 改为先备份再替换原子操作；git 路径解析改用 `-z`；校准 CJK `estimate_tokens`；`truncate_memory_summary` 改 O(N) 并强制 `< 10,000` 字节；新 rollout 短哈希改小写 base36（防大小写不敏感文件系统碰撞）；修复 `thread_id=` 精确正则与引用解析；`effective_activity_at` 取 `max(last_usage, generated_at)`；`forget` 先删 Engram 再删本地元数据并在部分失败时返回错误。

---

## 5. 不在 `v0.1.0` 范围内的事项（Non-Goals -> 留作 `v0.2.0`）

- 将 `consolidate.rs`、`ui_backend.rs`、`updater.rs`、`gateway.rs`、`transcript.rs` 拆分为多文件子模块。
- 用纯 Rust HTTP 客户端（`ureq` + `rustls`）全面替代 `curl` 子进程。
- 重构 `memory-bench` 评测方法学与外部数据集转换脚本（`v0.1.0` 仅修复 `engram_harness.rs` 中硬编码的 `/usr/local/bin/engram`，保证 `cargo test --workspace` 在三平台 100% 通过）。

---

## 6. 我已替你敲定的工程细节（供审阅核对）

以下细节在独立评审后已按最佳实践直接落盘到本设计文档，如有异议请指出：

1. **防冲突命名细节**：斜杠命令定为 `/cortext-consolidate`，侧边栏标题定为「Cortext 记忆」（工具名 `open_cortext_dashboard`），MCP 服务名定为 `agy-cortext-ui` 与 `agy-cortext-engram`，数据目录定为 `~/.agy-cortext/`。
2. **远程网关安全探测策略**：采用严格的「先保存连接再探测」策略（放宽 `config.rs` 允许 `gateway_model` 为空时先保存 URL/Key 环境变量名），拦截云元数据/链路本地地址（`169.254.0.0/16`、`fe80::/10`），同时允许用户主动保存的局域网 RFC1918 网关（如 `192.168.x.x`）。
3. **MCP App `postMessage` Origin 钉扎策略**：首次有效 `ui/initialize` 响应时动态钉住非 `"null"` 的 `event.origin`，仅在沙箱 `srcdoc`（`event.origin === "null"`）时回退 `targetOrigin = '*'`，兼顾安全与 Antigravity Webview 兼容性。
4. **Windows 安装脚本与 `engram.exe` 定位**：`scripts/install.ps1` 默认从 GitHub Releases 自动下载并校验安装 `agy-cortext.exe` 与 `engram.exe` 到 `%LOCALAPPDATA%\agy-cortext\bin` 并加入用户 `PATH`，同时支持 `-FromSource` 本地编译安装。
5. **文档入库位置**：本设计审批通过、初始化 `f:\work\agy-cortext` 仓库后，本设计文档将同步提交至 `docs/superpowers/specs/2027-01-01-agy-cortext-design.md`。

---

## 7. 验证与发布门槛

在推送到 `https://github.com/Onyu1551/agy-cortext` 并打 `v0.1.0` tag 前，以下 5 项必须全部绿灯：
1. `npm --prefix ui ci && npm --prefix ui run build`（0 TypeScript 错误）
2. `cargo test --workspace`（在 Windows 本地 100% 通过，含针对每项 P0/P1 修复的新增回归测试）
3. `cargo clippy --workspace --all-targets -- -D warnings`（0 警告）
4. `agy plugin validate --strict f:\work\agy-cortext`（严格模式通过）
5. GitHub Actions CI 在 `ubuntu-22.04`、`macos-26`、`windows-latest` 三平台全绿，随后打 `v0.1.0` tag 触发三平台预编译 Release 发布。
