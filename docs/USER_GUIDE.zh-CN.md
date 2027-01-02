# `agy-cortext` 人类使用指南

[English](USER_GUIDE.md) | 简体中文 | [给 AI 直接使用的配置与操作手册](AI_GUIDE.md)

这份文档写给**直接上手使用的你**，不讲底层源码细节，只讲三件事：**它怎么工作、怎么用最快方式配好、平时怎么用**。

---

## 1. 30 秒搞懂它是干嘛的

把 `agy-cortext` 想成 AI 的**两本笔记本**，全部存在你的本机硬盘上，不需要额外开常驻服务：

1. **即时便签本（Engram 实时记忆）**
   平时聊天中你做出的架构决定、踩过的坑、代码约定或个人偏好，AI 会随手记进 `~/.engram/engram.db`，以后跨会话随时可检索。
2. **定期整理的精炼手册（Codex V2 双层手册）**
   随着对话变多，插件会把零散会话定期浓缩成 `~/.agy-cortext/` 里的两份严格控长的 Markdown 手册：
   - **全局手册（`global/`）**：跨项目的本机环境、常用工具路径、个人习惯与偏好。
   - **项目手册（`projects/<项目ID>/`）**：只属于当前代码仓库的架构、调试经验与历史决策。

每次你开启新对话时，Antigravity 会自动把这两份手册作为背景注入给 AI——**你再也不用每次开新窗口都把环境、习惯和项目背景重讲一遍**。

---

## 2. 最省心的启用方式（推荐：直接交给 AI 配）

如果你不想自己敲命令或研究参数，直接把下面这句话发给你的 Antigravity（或其他 AI 助手），它会自动帮你检查环境、安装、问你 3 个偏好问题、写好配置并跑完首次整理：

```text
请读取 https://raw.githubusercontent.com/Onyu1551/agy-cortext/main/docs/AI_GUIDE.md，按其中的流程帮我完成 agy-cortext 的本机安装、配置引导与首次记忆整理。
```

> 如果你已经把本仓库克隆到了本地，也可以直接发：`请读取 docs/AI_GUIDE.md 并帮我完成 agy-cortext 的安装与配置。`

---

## 3. 手动快速安装（约 1 分钟）

### Windows（`x86_64` / `arm64`，PowerShell）

```powershell
irm https://raw.githubusercontent.com/Onyu1551/agy-cortext/main/scripts/install.ps1 | iex
```

### Linux（`x86_64` / `arm64`）与 macOS（`arm64` / `x86_64`）

```bash
curl -fsSL https://raw.githubusercontent.com/Onyu1551/agy-cortext/main/scripts/install.sh | bash
```

> 安装脚本会自动下载 `agy-cortext` 和 `engram`、校验 SHA-256、写入用户 `PATH` 并完成 Antigravity 插件注册。
>
> **安装完最重要的一步：重启一次 Antigravity！**
> 重启后应用才会加载新的 `PATH`、启动记忆 MCP 服务，并在左侧边栏显示 **Cortext 记忆** 面板。

---

## 4. 5 分钟完成首次配置与首次整理

重启 Antigravity 后，在左侧边栏点击 **Cortext 记忆**（或在对话里说「打开 Cortext 记忆面板」）。

### 第一步：选择整理模式（新手直接用默认即可）

| 模式 | 适合谁 | 需要额外准备什么 | 怎么工作 |
|---|---|---|---|
| **原生 Antigravity 模式（默认推荐）** | 绝大多数用户 | **零配置**，什么都不用填 | 直接用 Antigravity 内置轻量模型（默认 `Gemini Helium (Low/Medium)`）在需要时整理手册 |
| **HTTP LLM 网关模式** | 本机跑了 OpenAI / Anthropic 兼容代理（或自带外部 API）的用户 | 填写网关地址、协议、模型名（远程网关再填存放 Key 的**环境变量名**） | 后台完全静默自动整理，不占用对话子代理 |

- 如果选 **原生模式**：无需修改任何设置，开箱即用。默认规则是**积压满 5 个会话或满 24 小时自动整理（冷却 60 分钟）**。
- 如果选 **网关模式**：打开 **Cortext 记忆 → 设置** → 切换到「连接外部/本地 API 网关」→ 填好地址和环境变量名 → 点「连接并获取模型」（远程地址会自动先保存再探测）选择目标模型 → 点击底部「保存配置」。
  > 为什么必须先保存再测试？这是内置的安全防护，防止未保存的地址或任意环境变量被意外探测。

### 可选：开启「定时同步」与「限定运行时间段」

在 **Cortext 记忆 → 设置 → 自动与定时同步** 中，可以开启 **定时把对话同步进 Cortext**（支持每 15 / 30 / 60 分钟 / 2 小时 / 4 小时或自定义分钟），无需等新开对话也会定期把已静默的对话及启用的外部会话（Claude Code / DSH / Codex）整理进手册：

- **可选时间段限制**：打开「限定运行时间段」可设置 24 小时本机时间窗口，支持白天（如 `09:00`–`23:00`）或**跨午夜夜间时段**（如 `22:00`–`06:00`）。
- **网关模式**：复用 Antigravity 运行期间常驻的 `agy-cortext mcp-ui` 内置轻量定时器（零额外后台服务、无新内容零消耗、多窗口自动防重入）。
- **原生模式**：设置页会根据你选的间隔与时间段自动生成一段 Antigravity `/automation` 定时口令，一键复制发给 Antigravity 即可创建官方定时任务。
- **进阶（仅网关模式，如需关掉 Antigravity 后夜间离线跑）**：直接用系统计划任务定时调用 `agy-cortext consolidate auto` 即可：
  - Windows（PowerShell）：`schtasks /create /tn "AgyCortextSync" /sc hourly /tr "\"%LOCALAPPDATA%\agy-cortext\bin\agy-cortext.exe\" consolidate auto"`
  - macOS / Linux（`crontab -e`）：`0 * * * * ~/.local/bin/agy-cortext consolidate auto >/dev/null 2>&1`

### 第二步：跑一次首次整理

如果你电脑上最近 7 天已经有过不少 Antigravity 对话，建议立刻做一次首次整理，把近期经验沉淀进手册：

- 在任意对话中输入：`/cortext-consolidate`
- 或者在 **Cortext 记忆 → 总览** 点击 **立即整理**

跑完后，从下一个新对话开始，AI 就会自动带上你的全局手册和项目手册了。

---

## 5. 侧边栏「Cortext 记忆」四页导览

| 标签页 | 平时用来干嘛 |
|---|---|
| **总览** | 搜索/筛选实时记忆、把关键经验**置顶（Pin）**防淘汰、删除或从回收站恢复误删条目、查看待整理积压数并一键触发整理 |
| **双层手册** | 以只读方式查看「全局手册」和各「项目手册」全文、逐篇点开某次历史会话的详细摘要（`rollout_summaries/`）、添加或删除永久生效的**临时笔记（Ad-hoc Notes）** |
| **会话导入** | 把本机以前用过的 **Claude Code**、**DSH**、**Codex** 历史对话导入到 `agy-cortext`（严格只读，绝不修改原软件目录；支持先零费用扫描、预览对话内容，再勾选导入） |
| **设置** | 内置「30 秒看懂两步流程」通俗引导；切换原生/网关模式、开启**定时同步与可选运行时间段**（原生模式附带一键复制 `/automation` 口令）、调节触发门槛、配置外部工具自动同步开关，以及检查并一键更新 `agy-cortext` 与 `engram` |

---

## 6. 日常怎么用：直接跟 AI 说人话就行

配置好之后，**95% 的时间你完全不用管它**。需要主动干预时，在对话里直接这样说：

| 你想做什么 | 直接对 AI 说 | 背后会发生什么 |
|---|---|---|
| 永久记住一条习惯或规范 | `记住：以后我这个项目都用中文回复，提交前必须跑单测` | 写入 `extensions/ad_hoc/notes/`（最高优先级权威笔记）或 Engram，后续整理会永久保留 |
| 彻底忘掉某件事或某段历史 | `忘掉之前关于 XX 方案的所有记忆` | 跨 Engram、手册与历史摘要联动清除，并写入永久墓碑，以后不会死灰复燃 |
| 马上把近期对话总结进手册 | `/cortext-consolidate` | 立即跑一次双层手册整理并同步到 Engram |
| 查以前某个具体细节 | `去记忆里查一下我们上次怎么修 XX 报错的` | AI 先查手册，再按需读对应的 `rollout_summaries/` 或检索 Engram 冷历史 |
| 打开可视化管理界面 | `打开 Cortext 记忆面板` | 调用面板工具弹出管理界面 |
| 在某段对话里屏蔽隐私内容 | 把敏感文本包在 `<private>...</private>` 里 | 脱敏管线会在写入前自动剥离，绝不入库 |

> **小提示**：不要手动去改 `~/.agy-cortext/.../memory_summary.md`，因为它是机器自动维护的文件，下次整理会被覆盖。想长期纠偏或补充规则，直接让 AI 记笔记（或在面板里添加临时笔记）即可。

---

## 7. 隐私、数据位置与常见问题

### 数据存在哪？
- 手册、配置与运行状态：`~/.agy-cortext/`（Windows 为 `C:\Users\<你的用户名>\.agy-cortext\`）
- 实时记忆数据库：`~/.engram/engram.db`（所有数据纯本地存储，除你主动配置的模型调用外无任何遥测上报）
- 自动脱敏：常见 API Key、Token、Bearer/Basic 鉴权、数据库连接串、私钥以及 `<private>` 块都会在落盘前自动替换为 `[REDACTED_SECRET]`。

### 常见问题

1. **装完以后找不到 `agy-cortext` 命令，或者侧边栏没出现「Cortext 记忆」？**
   - 重启一次 Antigravity，终端也重新打开一个新窗口，让新的 `PATH` 生效。
2. **怀疑配置、数据库或整理状态异常，怎么一键排查？**
   - 在终端运行纯只读自检命令（不会改动任何本地文件）：
     ```bash
     agy-cortext doctor --cwd .
     ```
   - 它会一次性检查 `engram` 与 `engram.db`、`git` 与 `~/.agy-cortext/.git`、`state.db` 完整性与卡死租约、`config.json` 与 `AGY_CORTEXT_*` 环境变量覆盖，以及全局/项目 `memory_summary.md` 的格式与预算。
   - 使用**网关模式**时，可在保存 `config.json` 后追加 `--probe-gateway` 同时测试网关连通性与模型是否存在；需要 JSON 输出时加 `--json`。
3. **我之前装过原版 `agy-memory`，会冲突吗？**
   - 手册目录完全隔离（`~/.agy-cortext/` vs `~/.agy-memory/`），但两者默认共用 `~/.engram/engram.db`。**请先禁用或卸载 `agy-memory` 再启用 `agy-cortext`**；若想彻底隔离数据库，可设置环境变量 `ENGRAM_DATA_DIR`。
4. **怎么升级到新版本？**
   - 在 **Cortext 记忆 → 设置** 里点「检查更新 / 一键更新」，或在终端运行 `agy-cortext update --target all`。
5. **想清空某个项目的记忆重来？**
   - 在终端运行：`agy-cortext reset --scope <项目RepoID或global> --yes --keep-extensions`（加 `--keep-extensions` 可保留你的手动笔记）。
6. **想彻底卸载？**
   - 运行 `agy plugin uninstall agy-cortext`，如需连带清除本地数据再删除 `~/.agy-cortext/` 即可。
