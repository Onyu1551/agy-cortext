# `agy-cortext` 里程碑 1 设计文档：公开可复现对比评测、多模型实测与「好看又好用」首页重构

> **项目总方针**：**好看、好用、面向多 Agent 用户**（美观直观的视觉体验 + 普通人 30 秒看懂且低心智负担 + 逐步打通多 AI 编程客户端的本地持久化记忆层）。
> **目标仓库**：`Onyu1551/agy-cortext`（本地路径：`f:\work\agy-cortext`，当前版本 `v0.3.0`）
> **四步总路线位置**：**里程碑 1 / 4**（公开评测与首页重构 → 里程碑 2 记忆冲突检测与纠错 → 里程碑 3 Obsidian 风格可视化图谱与导出 → 里程碑 4 多客户端双向记忆同步）
> **同步用途**：既用于提升 GitHub 仓库首页转化率与开源可信度，也直接产出可用于制作评测视频（B 站 / YouTube）的实测数据、对比案例与高清 SVG 图表。

---

## 1. 意图与要解决的问题（Why & Intent）

当前 [README.md](../../../README.md) 与 [README.zh-CN.md](../../../README.zh-CN.md) 用大量篇幅罗列工程实现与安全细节（如 `ureq`、`ValidatingResolver`、各版本 Changelog），但普通用户点进仓库最先关心的 4 个问题却没有答案：

1. **安装之后能节省多少 Token？**
2. **一千次历史对话中能找回多少正确的信息？**
3. **会不会把不同项目的记忆搞混？**
4. **和原版相比，速度及准确率提升了多少？**

此外，社区用户还会关心常见插件生态兼容问题（如“和 `agy-dart` 冲突吗？”）。仓库虽然已内置 [crates/memory-bench](../../../crates/memory-bench/src/main.rs)，但尚未把「无记忆」「Codex 原生平铺」「原版 `sunstrikes/agy-memory v0.2.0`」「`agy-cortext v0.3.0`」放到同一份真实的 1,000 条多项目时间线上公平同台，也缺少真实旗舰大模型（首发实测 **Gemini Neon** 与 **Claude Opus 5.5**，并预留 **GPT-6.3** / **Astra** 兼容接口）的端到端答题对照、可视化 SVG 图表以及面向普通用户的首页叙事。

---

## 2. 目标、非目标与反目标（Goals, Non-Goals, Anti-Goals）

### 2.1 目标（Goals）
1. **升级 `crates/memory-bench` 为真实 1,000 条跨年多项目时间线的 4 列确定性基准（零费用、30 秒可复现）**：
   - 同一份确定性 **1,000 条双语多项目历史时间线**（覆盖 1–365 天真实活跃度与噪声分布，另保留 10,000 条 SQLite/Engram 扩展性压测），同台对比：
     - `no-memory`（无记忆基线：0% 跨会话找回，每次新会话需重读项目背景/源码）
     - `codex-v2`（OpenAI Codex 原生平铺记忆：单层 30 天 / 64 条上限、无冷库、无跨项目隔离）
     - `agy-memory-v0.2`（同源上游 `sunstrikes/agy-memory@5e9dc64` 真实行为基线：双层 + Engram，但 1–2 字中文 UI 搜索退化为 `load_all_observations` 全表读入内存线性扫描、无 `PostToolUse` 瘦身与零配置 I/O 短路、无 rollout 1 KiB 头部读取）
     - `agy-cortext`（当前 `v0.3.0`：双层 + 引用延长保留 90d/365d + Engram 冷库 + 1–2 字中文 SQLite 参数化 `LIKE ... LIMIT/OFFSET` + `LeanHookPayload` 零配置 `PostToolUse` 热路径 + 1 KiB 头部扫描 + 跨项目硬隔离）
   - 另在检索层单独保留 `engram-trigram-raw`（无 `LIKE` 回退的纯 FTS5 trigram 消融行），如实展示纯 trigram 在 1–2 字中文上的漏召回与 `LIKE` 回退的补齐收益，绝不将其错误归咎给 `agy-memory v0.2.0`。
   - 明确输出：**独立拆出的跨项目串台率（Cross-Project Leakage）**、1,000 条库找回率（含 >30 天冷记忆与 1–2 字中文短词）、`SessionStart` / `PostToolUse` / 1k–10k UI 短词搜索与 rollout 头部扫描延迟、以及透明的双口径（主对话上下文 + 含后台定期整理全口径）1/10/30/100 次会话 Token 账本。
2. **新增隔离可复现的多模型真实端到端实测套件（`benchmarks/live-e2e/`）**：
   - 拿同一批 **24 道高辨识度中英开发场景题**（每类 4 题：个人偏好 / 项目决策 / 显式版本更新 / 隐式方案失效 / >30 天冷故障修复 / 跨项目隔离防串台），在完全隔离、零插件污染的环境下，对每个旗舰模型分别实测 **3 种真实记忆条件**：
     - `no-memory`（无记忆）
     - `codex-v2`（平铺 30d/64cap 摘要 + 对称的 30d/64 热库 Top-3 词法检索）
     - `agy-cortext`（双层控长摘要 + 真实隔离 Engram Top-3 检索）
   - **首发实测模型**：使用 Antigravity 内置干净隔离代理（已实测验证 `excludeDefaultComponents: true` + `inheritCustomizations: false` + `inheritMcp: false` + `tools: []`，零插件/零钩子/零 MCP 注入，基础开销仅 ~563 tokens，跑完自动 `agy conversations clean --yes <id>` 清理临时会话），实测 **`Gemini Neon (High)`（`gemini-4-neon-high`）** 与 **`Claude Opus 5.5 (High)`（`claude-opus-5-5-high`）**；同时内置标准 `openai_compat` 与 `anthropic` HTTP 适配器与配置模板，方便后续随时接入 **GPT-6.3**、**Astra** 或任意模型一键补跑并刷新图表。
3. **「好看又好用」首页重构、生态兼容 FAQ 与双语评测报告**：
   - 新增 `docs/BENCHMARKS.md` 与 `docs/BENCHMARKS.zh-CN.md`，公开环境、方法论、全部假设边界、完整表格与一键复现命令。
   - 重写 [README.md](../../../README.md) 与 [README.zh-CN.md](../../../README.zh-CN.md) 首屏：突出「好看、好用、面向多 Agent 用户」总方针 + 回答 4 大用户问题的实测总表与高清 SVG 图表 + 生态兼容说明（明确回答与 `agy-dart` 零冲突且互补、仅勿与原版 `agy-memory` 并行）+ 路线图（冲突纠错 → Obsidian 风格图谱 → 多客户端双向同步）；将 `v0.3.0`～`v0.1.0` 工程细节折叠下沉至 `<details>`。
4. **视频直出素材包**：
   - 自动生成 3 张适配亮/暗双主题的高清 SVG 图表（`assets/benchmarks/*.svg`）及结构化 `benchmarks/results/video-data.json`（含全部实测数值 + 精选对比问答原文），直接用于 B 站 / YouTube 视频制作。

### 2.2 非目标（Non-Goals）
- **不改变 `agy-cortext` 任何运行时功能行为**：仅允许为 `crates/memory-bench` 实测 `PostToolUse` 与 rollout 头部扫描热路径做**纯可见性放宽**（`pub(crate)` / `pub(super)` → `pub`，零业务逻辑变更，[作者拍板]）。
- **不在本里程碑强拉学术数据集（LoCoMo / LongMemEval / STALE）**：保留现有脚本能力，主报告聚焦真实双语多项目编程场景。
- **不在本里程碑编写视频脚本或 Remotion 视频工程**：只交付可直接入画的真实数据包、对比案例与 SVG 图表。

### 2.3 反目标（Anti-Goals — 绝对红线）
- **绝不混淆上游基线**：严禁将 `codex-v2` 的平铺缺陷或纯 FTS5 trigram 无 `LIKE` 回退的表现错误归因给 `sunstrikes/agy-memory v0.2.0`；每一项差异必须对应源码级可核验事实。
- **绝不造假或隐藏假设**：
  - 无记忆基线的“重读文件 Token”必须显式标为透明参数假设（并给出真实文件实测参考区间）；
  - 后台整理 Token 必须透明单列，不得只报开场注入而隐瞒整理成本；
  - 未配置/未跑通的模型绝不允许填充估算或模拟柱状图，只展示真实跑完的数据。
- **绝不污染用户真实数据**：所有离线与端到端实测必须运行在独立 `TempDir`（`Ctx::for_home`、`AGY_CORTEXT_HOME`、`ENGRAM_DATA_DIR`、`AGY_CORTEXT_AUTO_CONSOLIDATE=0`、`AGY_CORTEXT_AUTO_UPDATE=0`），`agy_cli` 产生的临时会话必须在每题结束后通过 `agy conversations clean --yes <id>` 自动清理，绝不读写 `~/.agy-cortext/` 或 `~/.engram/engram.db`。
- **绝不泄露密钥**：脚本仅读取环境变量名或 `agy` 登录态，仓库、报告、日志中零明文密钥与主机敏感路径。

---

## 3. 约束条件（Constraints）

- **Windows 11 + PowerShell 5.1 工具链契约**：遵循 `agy-cortext-dev` 规则——Rust 命令前置 `.cargo\bin` 与 MinGW64 `PATH`，全部通过 `cargo clippy --workspace --all-targets -- -D warnings` 与 `cargo test --workspace`。
- **零新增前端依赖 / 不动 `ui/src/`**：本次不修改 MCP UI 前端源码，保持 `ui/dist/index.html` 与 `npm audit` 0 漏洞不变。
- **纯标准库 Python 评测脚本**：`benchmarks/live-e2e/run_e2e_bench.py` 与 `scripts/render_bench_charts.py` 仅使用 Python 3 标准库，零外部 `pip` 依赖。
- **全量公开可核验**：`benchmarks/live-e2e/corpus.json`、`questions.json` 与评分规则全部提交进仓库，任何读者均可复核。

---

## 4. 技术方案对比与选型（Approaches）

在头脑风暴阶段对比了 3 种方案，用户已选定 **方案 B**，并确认首发使用 Antigravity 内置 **`Gemini Neon`** 与 **`Claude Opus 5.5`**（预留 **GPT-6.3** / **Astra** HTTP 接入模板）：

| 方案 | 内容 | 取舍 | 决策 |
|---|---|---|---|
| **A. 纯确定性离线基准 + README 改版** | 仅扩展 `crates/memory-bench`，零 API 调用，30 秒复现。 | 零成本最快，但缺少真实旗舰大模型答题对比案例与实测 Token 账单，视频说服力不足。 | 否 |
| **B. 确定性 4 列基准 + 多旗舰模型真实端到端实测 + README 与 SVG 图表重构** | 方案 A 作为 30 秒免费复现主基线 + 24 题真实多模型端到端实测（首发 Gemini Neon + Claude Opus 5.5，扩展支持 GPT-6.3 / Astra）+ SVG 图表与视频数据包。 | 既有 1,000/10,000 条级硬核可复现指标，又有真实旗舰模型实测案例，最契合「好看又好用」与视频传播。 | **选定** |
| **C. 方案 A + 全量学术数据集（LoCoMo / LongMemEval / STALE）** | 额外拉取英文生活对话学术基准。 | 耗时较长且语料偏日常闲聊，离开发者编程体感较远。 | 延期 |

---

## 5. 详细设计

### 5.1 Part 1：升级 `crates/memory-bench`（真实 1,000 条时间线的 4 列确定性基准 `v3`）

一键复现命令：
```powershell
.\target\release\memory-bench.exe --dataset-name builtin --scales 1000,10000 --queries-per-scale 120 --include-engram-cli --out-json benchmarks/results/builtin.json
```

1. **真实 1,000 条确定性多项目时间线（`dataset.rs`）[作者拍板]**：
   - 将默认核心语料扩充为 **1,000 条带真实时间轴（`age_days` 分布在 1–365 天）与活跃度分布的 `BenchRecord`**（包含：全局跨项目偏好 10 条、项目 A 核心决策/显式版本演进链/隐式失效对/>30 天冷故障修复、项目 B 活跃决策与中文配置、以及 ~880 条按真实使用频率分布于项目 A/项目 B/其他服务的日常调试记录），使 `codex-v2`、`agy-memory-v0.2`、`agy-cortext` 全部在**完全相同的 1,000 条历史记录**上接受驱逐、召回与跨项目隔离评测（10,000 条规模则继续作为 Engram/SQLite 扩展延迟与稳定性压测）。
   - 查询集扩充为 **46 题**，明确拆分出：
     - `cross_project_isolation`（8 题，中英各半，双向测试：项目 A 问项目 B 专属配置 + 项目 B 问项目 A 专属配置）
     - `short_cjk`（6 题，1–2 字中文短词如 `"幽灵"`、`"重试"`、`"脱敏"`、`"租约"`、`"中文"`、`"窗口"`）
     - `cold_archived`（6 题，>30 天未活跃但有价值的排障/配置记忆）
     - `updated_conflict`（6 题，同 `topic_key` 版本演进 v1→v2→v3）
     - `implicit_invalidation`（6 题，不同 `topic_key` 的隐式失效对，诚实暴露纯词法污染）
     - `decision`（6 题）+ `global_pref`（4 题）+ `negative_abstention`（4 题，两项目皆不存在的概念）

2. **诚实的 4 列基线定义（`eviction.rs`、`recall.rs`、`hook_hotpath.rs`、`token_ledger.rs`）[作者拍板]**：
   - **`no-memory`**：找回率 `0.0%`、冷记忆 `0.0%`、串台率 `0.0%`；Token 账本按可配置参数 `--no-memory-reread-tokens`（默认 `4,500` tokens/会话，代表无记忆时新开对话需重读关键源码/手动重述背景的保守估计，报告中显式注明估算边界）计算累计开销。
   - **`codex-v2`**：平铺单层 30d/64cap Markdown，无冷库、无跨项目隔离，在 1,000 条时间线上真实呈现热槽淘汰与跨项目串台率。
   - **`agy-memory-v0.2`**：如实复现 `sunstrikes/agy-memory@5e9dc64` 行为——
     - 1–2 字中文 UI 搜索采用其真实实现 `load_all_observations`（全表加载进内存后线性扫描）对比 `agy-cortext` 的 SQLite 参数化 `LIKE ... LIMIT/OFFSET`（在 1k / 10k 规模下呈现真实的 UI 检索延迟与内存扫描行对比，召回率如实持平）；
     - 新增 **Layer 6（`hook_hotpath.rs`）**，通过纯可见性放宽（`pub(crate)` → `pub`，零行为改变）实测对比：
       1. `PostToolUse` 钩子在典型工具回调（非追踪工具 + 256 KB 巨型 `toolResponse`）上的**进程内处理延迟**（原版全量 `serde_json::Value` DOM 解析 + 读取 `config.json` vs `agy-cortext` `LeanHookPayload` + 非候选工具零配置 I/O 短路）；
       2. `rollout_summaries/` 目录（64 份 × ~6 KB 文件）列表加载延迟（原版全文读取 vs `agy-cortext` 1 KiB 头部读取）。
   - **`engram-trigram-raw`（单独消融行）**：不启用 `<3` 字符 `LIKE` 回退的纯 FTS5 trigram 查询，单独量化 1–2 字中文召回率的补齐收益。
   - **`agy-cortext`（v0.3.0）**：完整双层手册 + `CitedSelectionPolicy`（90d/365d）+ Engram 1k/10k 冷库 + 1–2 字中文 SQLite `LIKE` 回退 + `LeanHookPayload` 零配置热路径 + 1 KiB 头部扫描 + 跨项目硬隔离。

3. **透明的双口径多会话 Token 账本（`token_ledger.rs`）[作者拍板]**：
   - 对 `1 / 10 / 30 / 100` 次会话同时汇报两条口径：
     1. **主对话上下文 Token（`main_chat_tokens`）**：`N × (session_start_tokens + 1 × recall_reply_tokens_p50)`，直接决定旗舰主力模型的上下文消耗与响应速度；
     2. **全口径总 Token（`all_in_tokens`）**：主对话上下文 + 每 `min_sessions = 5` 次会话触发 1 次后台整理（分别列出 **Gateway Scoped Patch** 默认推荐行与 **Native** 对照行，并标注整理通常由低价轻量模型完成），同时计算精确的回本会话数（Break-even sessions）。
   - 报告顶部输出**「普通人 30 秒看懂总览表」**，直接一一对应回答 GPT 的 4 个核心问题。

---

### 5.2 Part 2：多旗舰模型真实端到端实测套件（`benchmarks/live-e2e/`）

1. **语料与 24 题集（`corpus.json` + `questions.json`，中英双语）**：
   - 双项目真实开发场景（项目 A：`cloud-orders`；项目 B：`edge-vision`），配套 1,000 条隔离 Engram 记录（120 条结构化记忆 + 880 条真实风格背景条目）与 **24 道新会话真实开发提问**（6 类 × 4 题：个人偏好 / 项目决策 / 显式版本更新 / 隐式依赖取代 / >30 天冷故障修复 / 跨项目隔离拒答）。
   - 确定性评分规则：每题定义 `must_contain_any`（命中关键正确事实）、`must_not_contain`（严禁答出旧版本错误值或另一项目串台值），跨项目隔离题要求明确表达“当前项目未配置/无记录”且不把项目 B 的参数张冠李戴；同步保存模型完整原始回答以供人工复核与视频展示。

2. **公平对称的 3 种真实实测条件（每模型 72 次调用）[作者拍板]**：
   - **`no-memory`**：仅发送统一任务说明与当前问题（零跨会话记忆），测真实裸奔答对率与盲猜率。
   - **`codex-v2`**：注入 `codex-v2` 30d/64cap 平铺摘要 + **对称的 Top-3 词法检索片段**（使用 `questions.json` 中公开声明的 `query_keywords`，仅检索其存活的 30d/64 热记录，保证与 `agy-cortext` 检索路径完全对称、无不公平偏差）。
   - **`agy-cortext`**：注入真实隔离生成的 `global/memory_summary.md` + `projects/<repo_id>/memory_summary.md` + 真实隔离 `engram` DB 按同一 `query_keywords` + `scope` 检索出的 Top-3 片段。
   - **手动重贴参考线（`manual-rebrief-ref`）**：额外在统计中标出同一项目核心背景文档的实测 Token 大小（~4,500 tokens，支持 `--include-manual-rebrief` 开关按需实跑），避免单轮裸奔 `no-memory`（~200 tokens 但答对率极低）在 Token 图上造成“有记忆反而多花 Token”的误解。

3. **零污染多模型统一执行器（`benchmarks/live-e2e/run_e2e_bench.py`，纯 Python 标准库）**：
   - **通道 1：`agy_cli`（首发实测 `Gemini Neon (High)` 与 `Claude Opus 5.5 (High)`）**：
     - 启动时在临时目录生成隔离代理 `.agents/agents/bench-clean.md`（`mainAgent: true`, `excludeDefaultComponents: true`, `inheritCustomizations: false`, `inheritMcp: false`, `tools: []`），并强制设置 `AGY_CORTEXT_HOME=<tmp>`、`ENGRAM_DATA_DIR=<tmp>`、`AGY_CORTEXT_AUTO_CONSOLIDATE=0`、`AGY_CORTEXT_AUTO_UPDATE=0`；
     - 调用 `agy -p <prompt> --agent bench-clean --model <model_id> --output-format json --disable-slash-commands --print-timeout 90s`；
     - 解析真实 `usage.input_tokens`、`output_tokens`、`thinking_tokens`、`duration_seconds`，并在每题完成后立即执行 `agy conversations clean --yes <conversation_id>`，保持用户本地对话列表完全干净；
     - 先跑 1 次 1 词校准题记录 `harness_base_tokens`（~563 tokens），同时报告 `raw_input_tokens` 与 `delta_context_tokens = raw_input_tokens - harness_base_tokens`，保证未来与直连 HTTP API 模型横向对比时口径完全统一。
   - **通道 2 & 3：`openai_compat` 与 `anthropic`**：
     - 在 `benchmarks/live-e2e/models.example.json` 中预置 `gpt-6.3`、`astra`、`deepseek` 等配置模板（仅存 `base_url` 与 `api_key_env` 环境变量名），用户随时补齐环境变量即可一键补跑并自动合并进汇总报告与 SVG 图表。
   - 支持 `--dry-run`（零 API 消耗校验全部 72 条 prompt 与关键词检索结果）、断点续跑缓存（按 `(model, condition, question_id)` 落盘到未跟踪的 `.cache/`），以及合并产出 `benchmarks/results/live-e2e-report.json`、`live-e2e-summary.md` 与 `video-data.json`。

---

### 5.3 Part 3：高清 SVG 图表与「好看又好用」首页重构

1. **自动生成的 3 张亮/暗双主题兼容 SVG 图表（`scripts/render_bench_charts.py`，纯 Python 标准库）**：
   - 所有数字直接从真实 `builtin.json` 与 `live-e2e-report.json` 读取，零手工填数：
     - `assets/benchmarks/token-savings.svg`：1 / 10 / 30 / 100 次会话累计 Token 对比（区分主对话上下文与含后台整理全口径）
     - `assets/benchmarks/recall-and-isolation.svg`：1,000 条时间线下的总找回率、>30 天冷记忆、1–2 字中文短词与跨项目串台率（0%），附 1k/10k 检索与热路径加速卡
     - `assets/benchmarks/multi-model-e2e.svg`：**Gemini Neon (High)** 与 **Claude Opus 5.5 (High)**（以及后续接入的任意模型）在「无记忆 vs Codex 平铺 vs `agy-cortext`」下的首轮答对率、踩旧坑率、跨项目串台率与新增上下文 Token 对比

2. **中英文 README 首屏重构（[README.md](../../../README.md) & [README.zh-CN.md](../../../README.zh-CN.md)）**：
   - **首屏定调**：Logo + 一句话定位（**好看、好用、面向多 Agent 用户的本地持久化记忆层**）+ 徽章（6 平台预编译 / 零常驻 / 本地隐私 / Apache-2.0）。
   - **为什么装它？实测说话（直接回答 GPT 的 4 个问题）**：一张大白话 4 行对比总表 + 嵌入 3 张实测 SVG 图表 + 一句 30 秒本地自测复现命令，链接至 `docs/BENCHMARKS*.md`。
   - **最快上手**：保留「AI 直接执行（零门槛）」与 Windows/macOS/Linux 一行脚本安装。
   - **常见问题与插件兼容（极简版）**：明确说明 **与 `agy-dart` 零冲突且高度互补**（`agy-cortext` 管跨会话长期记忆、`agy-dart` 管单会话提速瘦身，且 `agy-cortext` 已原生支持 `agy-dart` 读工具的热度统计；唯一不要并行启用的是同源上游 `agy-memory`）。
   - **路线图（Roadmap）**：清晰预告里程碑 2（记忆冲突检测与纠错台）→ 里程碑 3（Obsidian 风格交互知识图谱与一键 Vault 导出）→ 里程碑 4（多客户端双向记忆同步）。
   - **详细版本变更折叠**：将 `v0.3.0`～`v0.1.0` 的长篇技术更新收进 `<details>` 折叠块（保留链接至 `CHANGELOG.md`），让首屏清爽可读。

---

## 6. 留给实现者决定的细节（Left to the Builder）

- `hook_hotpath.rs` 的具体 warmup / 采样次数与微基准数据结构。
- SVG 图表的精确现代暗色卡片视觉设计、圆角/色板与中英文字体栈。
- 24 道端到端题目的具体题干措辞与关键词断言微调（须通过 `--dry-run` 与检索命中率自检）。
- `docs/BENCHMARKS.md` 与 `docs/BENCHMARKS.zh-CN.md` 的详细段落组织。

---

## 7. 验收标准（Acceptance Criteria）

1. `cargo clippy --workspace --all-targets -- -D warnings` 与 `cargo test --workspace` 全绿（含新增 `cross_project_isolation`、`short_cjk`、1,000 条时间线与 `hook_hotpath` 单测）。
2. 在本机真实运行新版 `memory-bench`（`--scales 1000,10000 --include-engram-cli`），隔离零污染，产出完整 `benchmarks/results/builtin.json`。
3. 运行 `benchmarks/live-e2e/run_e2e_bench.py --dry-run` 通过；真实运行 **Gemini Neon (High)** 与 **Claude Opus 5.5 (High)** 全量 24 题 × 3 条件实测，自动清理全部临时 Antigravity 会话，落盘 `live-e2e-report.json`、`live-e2e-summary.md` 与 `video-data.json`。
4. 由脚本从真实 JSON 自动生成 3 张 `assets/benchmarks/*.svg` 图表（零手改虚构数字），更新中英文 `README` 与 `docs/BENCHMARKS*.md`，并验证所有内部相对链接有效、工作区无残留密钥或临时缓存文件。
