# agy-cortext

[English](README.md) | 简体中文

面向 Antigravity 的安全加固、全平台双层持久化记忆插件（原生支持 **Windows `x86_64`**、**macOS `arm64`**、**Linux `x86_64`**）。本项目衍生自 [`sunstrikes/agy-memory`](https://github.com/sunstrikes/agy-memory)（`v0.2.0`，Apache-2.0）与 [`openai/codex`](https://github.com/openai/codex)（`codex-rs/memories/` 与 `codex-rs/ext/memories/`，Apache-2.0）。

它能在日常对话中自动沉淀架构决策、Bugfix 和个人偏好，定期提炼为严格校验的 Codex V2 双层 Markdown 手册（存储于 `~/.agy-cortext/`），并在 Antigravity 左侧边栏内嵌原生管理面板（**Cortext 记忆**），无需额外常驻服务。

> **共享 Engram 兼容性说明：** `agy-cortext` 拥有完全独立的数据目录（`~/.agy-cortext/`）与 `AGY_CORTEXT_*` 环境变量前缀，不会与 `agy-memory` 的手册或 `state.db` 冲突；默认共享 `~/.engram/engram.db` 以便直接检索既有实时记忆，如需隔离可通过 `ENGRAM_DATA_DIR` 指定独立目录。

## 快速安装

预编译 GitHub Release 支持 **Windows `x86_64`**、**Linux `x86_64`** 与 **macOS `arm64`**，全部附带 `SHA256SUMS.txt` 校验。

### Windows（`x86_64`，PowerShell）

#### 方式一：一键安装脚本（推荐）

自动从 GitHub Release 下载 `agy-cortext-windows-x86_64.zip` 与 `engram` Windows 版，校验 SHA-256，安装至 `%LOCALAPPDATA%\agy-cortext\bin`，幂等写入用户 `PATH`，并自动执行 `agy plugin validate --strict` 与 `agy plugin install`：

```powershell
irm https://raw.githubusercontent.com/Onyu1551/agy-cortext/main/scripts/install.ps1 | iex
```

或从本地源码仓库安装（支持 `-FromSource`、`-SkipEngram`、`-Version v0.1.0`）：

```powershell
git clone https://github.com/Onyu1551/agy-cortext.git
cd agy-cortext
powershell -ExecutionPolicy Bypass -File .\scripts\install.ps1 -FromSource
```

### Linux（`x86_64`）与 macOS（`arm64`）

#### 方式一：预编译 Release 脚本

```bash
set -euo pipefail
OS="$(uname -s)"; ARCH="$(uname -m)"
case "${OS}/${ARCH}" in
  Linux/x86_64) AGY_TARGET="linux-x86_64"; ENGRAM_SUFFIX="linux_amd64.tar.gz" ;;
  Darwin/arm64) AGY_TARGET="darwin-arm64"; ENGRAM_SUFFIX="darwin_arm64.tar.gz" ;;
  *) echo "暂不支持该预编译平台: ${OS}/${ARCH}"; exit 1 ;;
esac

TMP="$(mktemp -d)"; trap 'rm -rf "$TMP"' EXIT
BIN_DIR="${HOME}/.local/bin"
mkdir -p "${BIN_DIR}"

sha256_check() {
  local actual
  if command -v sha256sum >/dev/null 2>&1; then
    actual="$(sha256sum "$1" | awk '{print $1}')"
  else
    actual="$(shasum -a 256 "$1" | awk '{print $1}')"
  fi
  [ "$actual" = "$2" ] || { echo "SHA-256 校验失败: $1"; exit 1; }
}

fetch_asset() {
  local repo="$1" match="$2" out="$3" name url
  read -r name url <<<"$(curl -fsSL "https://api.github.com/repos/${repo}/releases/latest" | python3 -c '
import json, sys
m = sys.argv[1].lower()
for a in json.load(sys.stdin).get("assets", []):
    if a["name"].lower().endswith(m) or a["name"].lower() == m:
        print(a["name"], a["browser_download_url"]); break
' "$match")"
  [ -n "$name" ] || { echo "未在 $repo 找到匹配 $match 的资源"; exit 1; }
  curl -fsSL -o "${out}/${name}" "$url"
  echo "$name"
}

ENGRAM_TAR="$(fetch_asset Gentleman-Programming/engram "$ENGRAM_SUFFIX" "$TMP")"
ENGRAM_SUMS="$(fetch_asset Gentleman-Programming/engram "checksums.txt" "$TMP")"
sha256_check "${TMP}/${ENGRAM_TAR}" "$(awk -v f="$ENGRAM_TAR" '$2==f || $2=="*"f {print $1; exit}' "${TMP}/${ENGRAM_SUMS}")"
mkdir -p "${TMP}/engram" && tar -xzf "${TMP}/${ENGRAM_TAR}" -C "${TMP}/engram"
install -m 0755 "$(find "${TMP}/engram" -type f -name engram | head -n1)" "${BIN_DIR}/engram"

AGY_TAR="$(fetch_asset Onyu1551/agy-cortext "agy-cortext-${AGY_TARGET}.tar.gz" "$TMP")"
AGY_SUMS="$(fetch_asset Onyu1551/agy-cortext "SHA256SUMS.txt" "$TMP")"
sha256_check "${TMP}/${AGY_TAR}" "$(awk -v f="$AGY_TAR" '$2==f || $2=="*"f {print $1; exit}' "${TMP}/${AGY_SUMS}")"
mkdir -p "${TMP}/agy" && tar -xzf "${TMP}/${AGY_TAR}" -C "${TMP}/agy"
install -m 0755 "${TMP}/agy/bin/agy-cortext" "${BIN_DIR}/agy-cortext"

export PATH="${BIN_DIR}:${PATH}"
agy plugin validate --strict "${TMP}/agy/plugin"
agy plugin install "${TMP}/agy/plugin"
engram version && agy-cortext --version && agy plugin list
```

#### 方式二：从源码构建（全平台）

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
