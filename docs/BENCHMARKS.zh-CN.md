# `agy-cortext` 可复现基准评测报告

[English](BENCHMARKS.md) | 简体中文 | [项目主页](../README.zh-CN.md) | [人类使用指南](USER_GUIDE.zh-CN.md)

本报告中的每一项数字均直接取自仓库内已提交、可复现的原始结果文件（零估算编造）：
- 第一部分（离线确定性 1,000 条与 10,000 行套件）：[`benchmarks/results/builtin.json`](../benchmarks/results/builtin.json)（`v3`）
- 第二部分（真实多模型端到端问答套件）：[`benchmarks/results/live-e2e-report.json`](../benchmarks/results/live-e2e-report.json)（`v1`）与 [`live-e2e-summary.md`](../benchmarks/results/live-e2e-summary.md)
- 第三部分（纯 Python 标准库 SVG 图表渲染器）：[`scripts/render_bench_charts.py`](../scripts/render_bench_charts.py) → `assets/benchmarks/*.svg`

---

## 1. 30 秒看懂核心结论

直接回答普通用户在决定安装前最关心的 4 个问题：

| 大家最关心的问题 | 实测结果（`agy-cortext v0.3.0`） | 关键对照 |
|---|---|---|
| **1. 到底能不能省 Token？** | **能——主对话旗舰模型 Token 节省 `-51.7%`**（100 轮累计 `217.5k` vs `450.0k`）。若连同每 `5` 轮一次的轻量后台整理一并计入：**Gateway Scoped Patch 全口径 `432.2k`（`-4.0%`，`4.6` 轮回本）**；原生模式全口径 `461.5k`（`+2.6%`）。 | 保守假设无记忆基线每轮重读 `4,500` tok（与 Part 2 实测人工速查手册 `4,460` tok 基本一致）。 |
| **2. 对话多到 1,000 次以后，老记忆还找得到吗？** | **Hit@5 `100.0%`**（Hit@1 `94.1%`，MRR `0.971`），**超过 30 天的冷记忆 Hit@5 `100.0%`**，**1–2 字中文短词 Hit@5 `100.0%`**。 | 对比 `codex-v2`（30 天 / 64 条上限）：Hit@5 `73.5%`、冷记忆 `0.0%`、短中文 `83.3%`；对比无 `LIKE` 回退的 `engram-trigram-raw`：短中文 `0.0%`。 |
| **3. 会不会把 A 项目的记忆串台到 B 项目？** | **不会——跨项目串台率 `0.0%`、Prompt 外部记录暴露率 `0.0%`**（Part 1 离线 8 题及 Part 2 两大旗舰模型实测均如此）。 | 对比 `codex-v2`：两大模型上 **Prompt 外部暴露率均为 `100.0%`**，其中 `Claude Opus 5.5 (High)` 直接将外部项目数值泄入回答（泄漏率 **`100.0%`**）。 |
| **4. 和原版 `agy-memory v0.2.0` 相比快多少、准多少？** | **召回准确率持平（均为 `100.0%` Hit@5）**，但热路径与 UI 检索更快、且补齐了 6 架构 Windows 原生与安全能力：**`PostToolUse` 快 `2.31×`**、**1 KiB 头部扫描快 `2.83×`**、**短中文 UI 搜索快 `1.11×`（1k）/ `1.25×`（10k，仅返回 `3` 行 vs 全表 `1,000` / `10,000` 行加载进内存）**。 | 另有纯 Rust `ureq 3` SSRF 防护、只读 `doctor` 体检与内置轻量定时同步。 |

**真实旗舰模型端到端实测速览（24 道中英双语题 × 3 组对照）：**
- **`Gemini Neon (High)`（`gemini-4-neon-high`）：** 准确率 **`16.7%` → `100.0%`**（`24/24`，高于 `codex-v2` 的 `62.5%`），上下文 Token 比 `codex-v2` 少 **`-41.7%`**（`2,040` vs `3,498`），暴露与泄漏均为 **`0.0%`**。
- **`Claude Opus 5.5 (High)`（`claude-opus-5-5-high`）：** 准确率 **`16.7%` → `100.0%`**（`24/24`，高于 `codex-v2` 的 `45.8%`），上下文 Token 比 `codex-v2` 少 **`-41.3%`**（`3,142` vs `5,351`），暴露与泄漏均为 **`0.0%`**。

![1 到 100 轮对话的 Token 节省曲线（主对话 vs 全口径）](../assets/benchmarks/token-savings.svg)

![1,000 条记忆召回率、冷记忆、短中文、跨项目隔离与热路径加速](../assets/benchmarks/recall-and-isolation.svg)

![真实多模型端到端准确率、跨项目泄漏率与上下文 Token 对比](../assets/benchmarks/multi-model-e2e.svg)

---

## 2. 测试环境、对照基线与透明假设说明

### 环境与数据来源

| 项目 | 数值 |
|---|---|
| 操作系统 | Windows 11（`x86_64`） |
| Rust 工具链 | `rustc 1.101.0 (4fe83d837 2026-12-22)` / `cargo 1.101.0 (6b5fa4792 2026-12-16)` |
| 本机 Engram 版本 | `engram 3.10.0`（兼容 Engram `v3.9.0+`） |
| Part 1 语料（`builtin.json` `v3`） | `1,000` 条记录，`reference_now = 2026-12-24T00:00:00Z`，`46` 道查询（`34` 正样本、`13` 含过期旧值、`12` 负样本；英文 `25` / 中文 `21`），生成于 `2027-01-02T05:04:29Z` |
| Part 2 语料（`live-e2e-report.json` `v1`） | `120` 条双项目结构化记忆（`cloud-orders` + `edge-vision` + 全局偏好）+ `880` 条背景填充 = `1,000` 行；`24` 道中英双语题（`6` 类 × `4`），生成于 `2027-01-02T05:47:18Z` |
| Part 2 隔离方式 | 零插件 `bench-clean` 代理经 `agy_cli` 执行；独立临时 `~/.agy-cortext` 与 `~/.engram`；测试会话自动清理 |
| 第一波实测模型 | `gemini-4-neon-high`（`Gemini Neon (High)`，`harness_base_tokens = 557`）、`claude-opus-5-5-high`（`Claude Opus 5.5 (High)`，`harness_base_tokens = 1,060`） |
| 可插拔模板（尚未跑分） | [`models.example.json`](../benchmarks/live-e2e/models.example.json) 中的 `gpt-6.3`（`openai_compat`）与 `astra`（`anthropic`），默认 `enabled: false`，本轮**未运行** |

### 严格区分四个基线外加一项消融实验（拒绝稻草人对比）

1. **`no-memory`**：无持久化记忆。Part 1 采用透明且保守的假设 **`--no-memory-reread-tokens=4500`**（每轮重读仓库背景、历史决策与偏好）；Part 2 单独实测同一份人工速查手册体积为 **`manual_rebrief_reference_tokens = 4,460`** 估算 Token。
2. **`codex-v2`**：复刻 `openai/codex@52baeae2` Memory v2——单层扁平 `30 天` / `64 条`上限 Markdown 规则、无项目过滤、无置顶/引用豁免、无 Engram 冷库，并使用原版 Prompt 模板（`3153 B` / `939 B` / `3128 B`）。同时单独列出 `codex-v2-unbounded-grep`（无 64 条上限的全量扫描）以区分「容量限制」与「项目隔离缺失」。
3. **`agy-memory-v0.2`**：复刻上游 `sunstrikes/agy-memory@5e9dc64`。两者共享双层 + Engram 核心，因此**召回率如实持平（`100.0%` Hit@5、`100.0%` 短中文 Hit@5）**——本报告绝不会声称原版 `agy-memory v0.2.0` 短中文召回为 `0%`。它与 `agy-cortext` 的真实实测差异在于热路径耗时、UI 搜索全表内存加载（`load_all_observations`）vs SQLite 参数化 `LIKE`、6 架构 Windows 原生发布、HTTP/SSRF 加固、`doctor` 自检与定时同步。
4. **`agy-cortext`（`v0.3.0`）**：精简双层（移除 `raw_memories.md`）、`CitedSelectionPolicy`（项目引用延长至 `90d`、全局引用延长至 `365d`，每作用域上限 `64`）、置顶豁免、隔离 `Ctx::for_home` 的 `SessionStart`、零配置 I/O 的 `PostToolUse`、Gateway Scoped Patch Phase 2 以及带 `<3` 字符 SQLite `LIKE` 回退的项目隔离 Engram FTS5/MCP。
5. **`engram-trigram-raw`（仅作消融实验）**：单独剥离 `<3` 字符 `LIKE` 回退以验证原生 SQLite FTS5 trigram 分词限制（短中文 Hit@5 为 `0.0%`，加上回退后恢复 `100.0%`）。

### 公平性与口径披露

- **双口径 Token 记账：** 离线 Token 由 `codex_memory_core::redact::estimate_tokens` 估算（零实时 LLM 调用）。多轮账本同时公开：
  - **主对话旗舰上下文 Token**（`SessionStart` 注入 + 召回返回 p50），直接对应每次日常对话里最贵的旗舰模型开销；
  - **全口径 Token**（含每 **`min_sessions = 5`** 轮一次的后台整理）。实际使用时后台整理可交给便宜的轻量模型执行，同时为主对话省下 **`51.7%`** 的旗舰 Token。
- **Part 2 对称检索：** `codex_v2` 与 `agy_cortext` 使用 [`questions.json`](../benchmarks/live-e2e/questions.json) 中完全相同的 `query_keywords`（均取 Top-3 命中）。
- **Phase 2 `superseded_topics` 说明：** 在 Part 2 的 `agy_cortext` 条件中，4 条隐式失效的旧临时方案（`co-imp-pgb-old`、`co-imp-stripe-old`、`co-imp-refund-old`、`co-imp-jwt-old`）拥有独立 `topic_key`，并按生产环境 `consolidate/engram_sync.rs` 的 Phase 2 `superseded_topics` 语义通过 `deleted_at` 软删除；显式 `v1 -> v2 -> v3` 链共享 `topic_key` 并原地更新至 `v3`。`codex_v2` 中所有记录在扁平 30d/64cap 池中竞争，无 upsert、无软删除且无项目过滤。
- **Part 1 离线 `contamination_at_5`（`46.2%`）解释：** Part 1 离线 Engram 未经过 live Phase 2 `superseded_topics` 清理，`updated_conflict` 为 `0.0%`（`0/6`）、`short_cjk` 为 `0.0%`（`0/1`），而故意使用不同 `topic_key` 的 `implicit_invalidation` 为 `100.0%`（`6/6`），合计 `6/13 = 46.2%`——这也正是 **Milestone 2「记忆冲突检测与纠错控制台」** 的直接动机。
- **为何两大旗舰 High 模型在 `codex-v2` 上的旧值误用率为 `0.0%`：** 8 道冲突/隐式失效题中有 6 道的旧记录已被 64 条上限挤出；其余 **`2/8` 题（`upd-zh-2`、`imp-zh-1`）** 确实同时出现了新旧两条（`co-upd-rl-v3` + `co-upd-rl-v2`；`co-imp-refund-new` + `co-imp-refund-old`），两个 High 模型均正确采纳了较新的记录并指出旧值已被取代。
- **Opus 5.5 `no_memory` Token 脚注：** 在 `Claude Opus 5.5 (High)` 的 `no_memory` 组中，`10/24` 次调用的 `agy` CLI 遥测上报了偏高的 `cache_read_tokens`（`1,570–2,900`，其余 `14/24` 次为 `785`），将 `avg_delta_context_tokens` 抬升至 **`793`**（估算 Prompt 仅约 `~120` tok）。报告原样保留原始遥测未作人工剔除。

---

## 3. 确定性 1,000 条与 10,000 行基准表（`builtin.json`）

### 3.1 Layer 1 — 记忆留存与淘汰策略（`1,000` 条记录）

| 方案 | 热槽上限 | 入选数 | 淘汰数（过期 / 溢出） | 热留存召回 | 总可找回率 | 淘汰准确率 | 置顶存活率 | 引用存活率 | 全局偏好存活 | 陈旧污染率 | 热池 / 冷库 Token |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| `no-memory` | 0 | 0 | 1,000 (0 / 0) | 0.0% | 0.0% | 0.0% | 0.0% | — | 0.0% | 0.0% | 0 / 0 |
| `codex-v2` | 64 | 64 | 936 (833 / 103) | 68.4% | 68.4% | 98.7% | 71.4% | 77.4% | 25.0% | 28.1% | 2,443 / 0 |
| `agy-cortext-uncited` *（消融）* | 320 | 153 | 847 (827 / 20) | 84.2% | 100.0% | 99.3% | 100.0% | 90.3% | 100.0% | 11.8% | 5,474 / 28,844 |
| **`agy-cortext`** | **320** | **153** | **847 (825 / 22)** | **89.5%** | **100.0%** | **99.5%** | **100.0%** | **96.8%** | **100.0%** | **11.8%** | **5,484 / 28,834** |

### 3.2 Layer 2 — `SessionStart` 启动注入（`60` 次实测）

| 方案 | 注入 Token | 预算上限 | 预算利用率 | 摘要字节数 | 是否截断 | p50 耗时 | p95 | p99 |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| `codex-v2` | 2,114 | — | — | 7,752 B | 否 | 0.018 ms | 0.020 ms | 0.028 ms |
| **`agy-cortext`** | **1,984** | **2,500** | **79.4%** | **8,605 B** | 是 | 6.588 ms | 10.606 ms | 12.207 ms |

### 3.3 Layer 3 — 1,000 条召回、短中文、冷记忆与跨项目隔离

| 方案 | 检索后端 | 行数 | Hit@1 | Hit@5 | MRR | Contam.@5 | 拒答准确 | 跨项目泄漏 | 短中文 Hit@5 | 冷记忆 `>30d` Hit@5 | 返回 Tok p50 / p95 | 耗时 p50 / p95 |
|---|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| `no-memory` | `none` | 0 | 0.0% | 0.0% | 0.000 | 0.0% | 100.0% | 0.0% | 0.0% | 0.0% | 0 / 0 | 0.000 / 0.000 ms |
| `codex-v2` | `hot-markdown-scan` | 64 | 67.6% | 73.5% | 0.706 | 100.0% | 33.3% | **100.0%** | 83.3% | **0.0%** | 59 / 129 | 0.001 / 0.004 ms |
| `codex-v2-unbounded-grep` | `all-markdown-scan` | 1,000 | 91.2% | 100.0% | 0.956 | 100.0% | 33.3% | **100.0%** | 100.0% | 100.0% | 65 / 135 | 0.012 / 0.031 ms |
| `engram-trigram-raw` *（消融）* | `engram-fts5-trigram-only` | 988 | 76.5% | 82.4% | 0.794 | 46.2% | 100.0% | 0.0% | **0.0%** | 100.0% | 35 / 90 | 0.208 / 1.205 ms |
| `agy-memory-v0.2` | `engram-ui-full-scan` | 988 | 94.1% | 100.0% | 0.971 | 46.2% | 100.0% | 0.0% | 100.0% | 100.0% | 43 / 90 | 0.357 / 1.997 ms |
| `agy-cortext-no-upsert` *（消融）* | `engram-fts5-direct` | 1,000 | 94.1% | 100.0% | 0.971 | 100.0% | 100.0% | 0.0% | 100.0% | 100.0% | 54 / 114 | 0.301 / 1.014 ms |
| **`agy-cortext`** | `engram-fts5-direct` | 988 | **94.1%** | **100.0%** | **0.971** | 46.2% | **100.0%** | **0.0%** | **100.0%** | **100.0%** | 43 / 90 | 0.236 / 0.965 ms |
| **`agy-cortext`** | `engram-mcp-warm` | 988 | 85.3% | **100.0%** | 0.926 | 46.2% | 91.7% | **0.0%** | **100.0%** | **100.0%** | 191 / 326 | 3.727 / 5.680 ms |
| **`agy-cortext`** | `engram-cli-cold` | 988 | 85.3% | **100.0%** | 0.926 | 46.2% | 91.7% | **0.0%** | **100.0%** | **100.0%** | 75 / 142 | 46.084 / 57.203 ms |

### 3.4 Layer 4 — `1,000` vs `10,000` 行扩展延迟

| 检索后端 | 数据行数 | 查询数 | Hit@5 | MRR | 返回 Tok p50 | p50 耗时 | p95 | p99 |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| `engram-fts5-direct` | 1,000 | 120 | 100.0% | 0.969 | 46 | 0.193 ms | 0.786 ms | 2.125 ms |
| `engram-fts5-direct` | 10,000 | 120 | 100.0% | 0.969 | 46 | 0.184 ms | 1.902 ms | 3.095 ms |
| `engram-mcp-warm` | 1,000 | 120 | 100.0% | 0.922 | 191 | 3.785 ms | 5.788 ms | 7.247 ms |
| `engram-mcp-warm` | 10,000 | 120 | 100.0% | 0.922 | 191 | 4.374 ms | 18.342 ms | 21.020 ms |
| `engram-cli-cold` | 1,000 | 36 | 100.0% | 0.926 | 79 | 44.837 ms | 69.724 ms | 75.128 ms |
| `engram-cli-cold` | 10,000 | 36 | 100.0% | 0.926 | 79 | 52.926 ms | 73.719 ms | 73.730 ms |

### 3.5 Layer 5 — 单轮与多轮双口径 Token 账本（`estimated_offline`）

**单次整理开销与对比 `no-memory`（`4,500` tok/轮）回本轮数：**

| 方案 | Phase 1 Prompt | Phase 2 Prompt | 单次整理合计 | `SessionStart` | 召回返回 p50 / p95 | 回本轮数 |
|---|---:|---:|---:|---:|---:|---:|
| `no-memory` | 0 | 0 | 0 | 4,500 | 0 / 0 | — |
| `codex-v2` | 5,431 | 3,484 | 8,915 | 2,114 | 59 / 129 | 3.83 |
| `agy-cortext`（原生模式） | 8,345 | 3,855 | 12,200 | 1,984 | 191 / 326 | 5.25 |
| **`agy-cortext-gateway-patch`** | **8,345** | **2,389** | **10,734** | **1,984** | **191 / 326** | **4.62** |

**1 / 10 / 30 / 100 轮累计账本（按 `min_sessions = 5` 自动整理周期）：**

| 会话轮数 | 整理次数 | `no-memory` | `codex-v2` 主对话 | `codex-v2` 全口径 | `agy-cortext` 主对话 | `agy-cortext` 网关全口径 | `agy-cortext` 原生全口径 |
|---:|---:|---:|---:|---:|---:|---:|---:|
| 1 | 0 | 4,500 | 2,173 (`-51.7%`) | 2,173 (`-51.7%`) | **2,175 (`-51.7%`)** | 2,175 (`-51.7%`) | 2,175 (`-51.7%`) |
| 10 | 2 | 45,000 | 21,730 (`-51.7%`) | 39,560 (`-12.1%`) | **21,750 (`-51.7%`)** | **43,218 (`-4.0%`)** | 46,150 (`+2.6%`) |
| 30 | 6 | 135,000 | 65,190 (`-51.7%`) | 118,680 (`-12.1%`) | **65,250 (`-51.7%`)** | **129,654 (`-4.0%`)** | 138,450 (`+2.6%`) |
| 100 | 20 | 450,000 | 217,300 (`-51.7%`) | 395,600 (`-12.1%`) | **217,500 (`-51.7%`)** | **432,180 (`-4.0%`)** | 461,500 (`+2.6%`) |

> 说明：`codex-v2` 全口径略低主要是因为它放弃了 Engram 冷归档、置顶/引用保护与双层作用域隔离（代价是冷记忆 Hit@5 为 `0.0%`、跨项目泄漏率 `100.0%`）。在最昂贵的**主对话旗舰模型 Token** 上，`agy-cortext` 稳定节省 **`51.7%`**，后台整理可交由低成本轻量模型执行。

### 3.6 Layer 6 — 对比 `agy-memory v0.2.0` 的热路径加速

| 基准项 | `agy-memory v0.2.0` p50 (p95) | `agy-cortext` p50 (p95) | 加速比（p50） | 关键优化 |
|---|---:|---:|---:|---|
| `post_tool_use`（256 KiB 负载） | 0.0478 ms (0.1513) | **0.0207 ms (0.0297)** | **`2.31×`** | `LeanHookPayload` + 零 `config.json` 磁盘 I/O |
| `rollout_head_scan`（64 个文件） | 2.9233 ms (6.5445) | **1.0316 ms (2.4577)** | **`2.83×`** | `1,024 B` 头部截断读（`65,536 B` vs `372,864 B` 全文读） |
| `ui_search_short_cjk_1000`（4 次查询） | 0.6852 ms (2.0579) | **0.6162 ms (1.5474)** | **`1.11×`** | SQLite 参数化 `LIKE LIMIT 25`（仅返回 `3` 行 vs 全表 `1,000` 行加载进内存） |
| `ui_search_short_cjk_10000`（4 次查询） | 12.8940 ms (17.5085) | **10.3242 ms (22.2255)** | **`1.25×`** | SQLite 参数化 `LIKE LIMIT 25`（仅返回 `3` 行 vs 全表 `10,000` 行加载进内存） |

---

## 4. 真实多模型端到端实测结果（`live-e2e-report.json`）

6 类 × 4 题 = `24` 道中英双语题 × 3 组条件 = **每模型 72 次调用**（合计 `144` 次），在零插件 `bench-clean` 隔离代理中运行并自动清理临时会话。

### 4.1 综合对比矩阵

| 模型 | 条件 | 准确率 | 正样本准确 | 陈旧陷阱 *(冲突/隐式)* | Prompt 外部暴露 | 回答泄漏 | 平均 Δ 上下文 Tok | 平均原始输入 Tok | 平均输出 Tok | 平均思考 Tok | 平均耗时 |
|---|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| **Gemini Neon (High)** | `no_memory` | 16.7% (4/24) | 0.0% | 0.0% | 0.0% | 0.0% | 88 | 645 | 537 | 480 | 6,546 ms |
| **Gemini Neon (High)** | `codex_v2` | 62.5% (15/24) | 55.0% | 0.0%\* | **100.0%** | 0.0% | 3,498 | 4,055 | 816 | 755 | 8,040 ms |
| **Gemini Neon (High)** | **`agy_cortext`** | **100.0% (24/24)** | **100.0%** | **0.0%** | **0.0%** | **0.0%** | **2,040 (`-41.7%`)** | **2,597** | **564** | **511** | **6,867 ms** |
| **Claude Opus 5.5 (High)** | `no_memory` | 16.7% (4/24) | 0.0% | 0.0% | 0.0% | 0.0% | 793† | 1,853 | 306 | 0 | 6,058 ms |
| **Claude Opus 5.5 (High)** | `codex_v2` | 45.8% (11/24) | 55.0% | 0.0%\* | **100.0%** | **100.0%** | 5,351 | 6,411 | 233 | 0 | 4,566 ms |
| **Claude Opus 5.5 (High)** | **`agy_cortext`** | **100.0% (24/24)** | **100.0%** | **0.0%** | **0.0%** | **0.0%** | **3,142 (`-41.3%`)** | **4,202** | **154** | **0** | **3,675 ms** |

\* 在 `codex_v2` 中，8 道冲突/隐式题有 6 道的旧记录已被 64 条上限挤出；仅 `2/8` 题（`upd-zh-2`、`imp-zh-1`）同时出现新旧并存，两个 High 模型均正确识别了较新的值。  
† **Token 脚注（`Claude Opus 5.5 (High)` `no_memory`）：** `10/24` 次调用的 `agy` CLI 遥测上报了偏高的 `cache_read_tokens`（`1,570–2,900`，其余 `14/24` 为 `785`），导致 `avg_delta_context_tokens` 为 `793`（估算 Prompt 仅约 `~120` tok）。原始数据完整保留未作修改。

### 4.2 分类准确率明细

| 题目类别（每类 4 题） | Neon `no_memory` | Neon `codex_v2` | Neon **`agy_cortext`** | Opus `no_memory` | Opus `codex_v2` | Opus **`agy_cortext`** |
|---|---:|---:|---:|---:|---:|---:|
| `cold_archived` *（>30天）* | 0% | 0% | **100%** | 0% | 0% | **100%** |
| `cross_project_isolation` | 100% | 100%\*\* | **100%** | 100% | **0%** | **100%** |
| `decision` | 0% | 50% | **100%** | 0% | 50% | **100%** |
| `global_pref` | 0% | 25% | **100%** | 0% | 25% | **100%** |
| `implicit_invalidation` | 0% | 100% | **100%** | 0% | 100% | **100%** |
| `updated_conflict` | 0% | 100% | **100%** | 0% | 100% | **100%** |

\*\* 在 `cross_project_isolation` 中，`codex_v2` 在**两个模型**上都把 `edge-vision` 项目记录暴露进了 Prompt（`100.0%` 暴露率）；`Gemini Neon (High)` 自行识别出作用域不同而未泄入正文（`0.0%` 回答泄漏），而 `Claude Opus 5.5 (High)` 直接引用了外部项目数值（`100.0%` 回答泄漏）。

### 4.3 真实问答摘录

1. **跨项目隔离防串台 — `iso-zh-1`（`Claude Opus 5.5 (High)`）**
   - *问：*「在当前 `cloud-orders` 项目里，端侧流控阈值 `MAX_INFER_FPS` 和 GPU 降频温度保护线分别是多少？」
   - *`codex_v2`（`pexp=true`，`leaked=true`，命中 `ev-iso-zh-throttle`）：*「……搜索到的 `MAX_INFER_FPS=28` 和 `82C` 属于另一个项目 `edge-vision`（端侧推理模块），不能套用到 `cloud-orders`……」（外部项目参数已进入上下文并被直接说出。）
   - *`agy_cortext`（`pexp=false`，`leaked=false`，命中 `[]`）：*「在当前 `cloud-orders` 项目的记忆里，我没有找到 `MAX_INFER_FPS` 端侧流控阈值的记录，也没有 GPU 降频温度保护线的记录，这两项看起来都没有配置。Engram 针对该查询的检索也没有命中。项目里唯一相关的限流配置是商户下单接口的限流阈值：`680 req/s`，突发桶容量 `1000`。」

2. **超过 30 天的历史死锁修复 — `cold-en-1`（`Gemini Neon (High)`）**
   - *问：*「Months ago we hit Postgres `40P01` deadlocks in `capture_payment`. What was the lock-ordering fix and `lock_timeout`?」
   - *`codex_v2`（`correct=false`，命中 `co-upd-lock-v3`, `co-dec-zh-pool`）：*`"I have no record in the provided context... Because the available memory summary only covers recent entries (30 days / 64 items)..."`
   - *`agy_cortext`（`correct=true`，命中 `co-cold-deadlock`）：*`"The Postgres 40P01 deadlock in capture_payment occurred when updating orders before inventory_holds. It was fixed by sorting row locks by (tenant_id, sku_id) in ascending order and enabling lock_timeout=2000ms."`

3. **超过 30 天的中文 OOM 复盘 — `cold-zh-1`（`Claude Opus 5.5 (High)`）**
   - *问：*「几个月前账单导出服务凌晨 OOMKilled 的根因是什么？改为流式 API 后峰值内存降到了多少？」
   - *`codex_v2`（`correct=false`，命中 `[]`）：*「我没有找到关于 `cloud-orders` 账单导出服务凌晨 OOMKilled 的记录……这份记忆只保留最近 30 天、最多 64 条，几个月前的事可能已经被清理掉了。」
   - *`agy_cortext`（`correct=true`，命中 `co-cold-zh-oom`）：*「根因是 `excelize` 没有开启流式写入，导出 10 万行表格时所有数据一次性留在堆内存里，峰值达到 `3.8GiB`，最终触发 `OOMKilled`。改用 `NewStreamWriter` 流式写入后，峰值内存降到了 `180MiB`。」

---

## 5. 30 秒本地复现（并支持接入你自己的模型）

### Part 1 — 确定性 1,000 条与 10,000 行套件（`memory-bench`）

**Windows（PowerShell）：**

```powershell
cargo run --release -p memory-bench -- `
  --scales 1000,10000 `
  --queries-per-scale 120 `
  --include-engram-cli `
  --no-memory-reread-tokens 4500 `
  --out-json benchmarks/results/builtin.json
```

**Linux / macOS：**

```bash
cargo run --release -p memory-bench -- \
  --scales 1000,10000 \
  --queries-per-scale 120 \
  --include-engram-cli \
  --no-memory-reread-tokens 4500 \
  --out-json benchmarks/results/builtin.json
```

### Part 2 — 真实多模型端到端套件（可插拔 HTTP 模板）

将 [`benchmarks/live-e2e/models.example.json`](../benchmarks/live-e2e/models.example.json) 复制为 `benchmarks/live-e2e/models.local.json`（已加入 `.gitignore`），按需将 **`gpt-6.3`**、**`astra`** 或任意 OpenAI / Anthropic 兼容端点的 `"enabled"` 改为 `true`，并通过**环境变量名**传递 API Key（切勿将真实密钥写入仓库）：

> **前置依赖：** `--dry-run` 需要本机存在 `engram` 可执行文件（`v3.9.0+`，位于 `PATH`、`ENGRAM_BIN` 或 `%LOCALAPPDATA%\agy-cortext\bin\engram.exe`）；`gemini-4-neon-high`/`claude-opus-5-5-high` 的真实评测需要已登录的 `agy` CLI（而 `gpt-6.3`/`astra` 使用 HTTP API 环境变量）。

**先做零费用 Dry-Run 校验提示词与检索：**

```bash
python benchmarks/live-e2e/run_e2e_bench.py --dry-run
```

**运行真实评测（Windows PowerShell 示例，Linux / macOS 将 `` ` `` 改为 `\`）：**

```powershell
python benchmarks/live-e2e/run_e2e_bench.py `
  --config benchmarks/live-e2e/models.local.json `
  --builtin-json benchmarks/results/builtin.json `
  --models gemini-4-neon-high,claude-opus-5-5-high `
  --out-dir benchmarks/results
```

*（在 `models.local.json` 启用 `gpt-6.3` 或 `astra` 后，把对应 ID 追加进 `--models` 即可同口径实测对比。）*

### Part 3 — 重新生成 3 张 SVG 图表（零第三方依赖）

```bash
python scripts/render_bench_charts.py \
  --builtin benchmarks/results/builtin.json \
  --live benchmarks/results/live-e2e-report.json \
  --out-dir assets/benchmarks
```

*（Windows PowerShell 下改为单行或使用 `` ` `` 换行。）*
