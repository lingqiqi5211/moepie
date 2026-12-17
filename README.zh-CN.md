<div align="center">

<a href="https://github.com/lingqiqi5211/moepie"><img src="site/public/img/icon-256.png" width="112" alt="moepie"></a>

# moepie

### 所有 Agent 的模型，一处管起来。

**Claude Code 跑 Kimi，Codex 跑 DeepSeek，Gemini CLI 跑 GLM，OpenCode 用你的 ChatGPT 订阅。**<br>
在菜单栏、桌面窗口、终端 TUI 或浏览器里点一下就能换模型；所有 Agent 共用一个本地网关，某个账号额度耗尽时自动切到下一个账号。<br>
基于 [yetone/magpie](https://github.com/yetone/magpie) 持续维护，换成猫派图标，并加入便携数据目录、请求流量拆解和默认关闭赞助商推荐等改动。

[![Release](https://img.shields.io/github/v/release/lingqiqi5211/moepie?label=release&color=111111)](https://github.com/lingqiqi5211/moepie/releases/latest) [![Stars](https://img.shields.io/github/stars/lingqiqi5211/moepie?style=flat&color=111111)](https://github.com/lingqiqi5211/moepie/stargazers) [![Docker](https://img.shields.io/badge/Docker-ghcr.io-2496ED?logo=docker&logoColor=white)](#docker) [![License](https://img.shields.io/badge/license-MIT-111111)](LICENSE)<br>
![macOS](https://img.shields.io/badge/macOS-000000?logo=apple&logoColor=white) ![Windows](https://img.shields.io/badge/Windows-0078D4?logo=windows&logoColor=white) ![Linux](https://img.shields.io/badge/Linux-FCC624?logo=linux&logoColor=black) ![Docker](https://img.shields.io/badge/Docker-2496ED?logo=docker&logoColor=white) ![Termux](https://img.shields.io/badge/Termux-000000?logo=android&logoColor=white)

**[下载发布版](https://github.com/lingqiqi5211/moepie/releases/latest)** &nbsp;·&nbsp; **[moepie 的独立特性](#moepie-的独立特性)** &nbsp;·&nbsp; **[快速开始](#快速开始)** &nbsp;·&nbsp; **[分支说明](docs/fork.md)** &nbsp;·&nbsp; **[完整参考（英文）](docs/reference.md)** &nbsp;·&nbsp; [English](README.md) · **简体中文**

<br>

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/img/agents-zh-dark.png">
  <img src="docs/img/agents-zh-light.png" width="900" alt="moepie 的 Agent 页面：在一张列表里为 Claude Code、Codex、Gemini CLI、OpenCode、Antigravity CLI、Pi 和 Goose 配置模型与方案">
</picture>

</div>

<br>

## moepie 解决的问题

每个编程 Agent 都把模型配置写在自己的文件里，格式、API key 和请求地址各管各的。你花钱买的订阅通常也只能在对应的那一个 Agent 里使用。`moepie` 用一个桌面应用和本地网关把它们统一接起来：

- **同一张列表给所有 Agent 选模型**：`moepie` 会以原子方式改写 Agent 配置文件里对应的模型项，原有的注释、键序和排版都会保留。
- **一个服务商处处可用**：`moepie` 支持把 API key、本地模型（Ollama / LM Studio）以及本机已登录的 Claude、ChatGPT、Copilot、Gemini、Grok 订阅统一提供给其他 Agent 调用。
- **额度耗尽不断线**：当前账号或模型不可用时，网关会自动切到同服务商的下一个账号，或按路由组顺位切到备选模型，正在运行的 Agent 不会看到报错。如果只配了一个账号且没有建路由组，网关没有可切换的目标，就会把上游错误原样返回。
- **敏感信息留在本地**：在 **设置 → 隐私** 打开隐私脱敏后（默认关闭），提示词里的 API key、密码和邮箱会在离开电脑前替换成占位符，上游回复回来后再换回原值。

`moepie` 支持 macOS、Windows 和 Linux（菜单栏、桌面窗口、终端 TUI、Web 界面和命令行），也支持 Docker 部署与 Termux。

## moepie 的独立特性

`moepie` 会按需挑选并合并上游 [yetone/magpie](https://github.com/yetone/magpie) 的改动，并维护了以下分支特性：

| 模块 | moepie 提供的改动 |
| :-- | :-- |
| **干净的默认界面** | 默认关闭内置赞助商和合作伙伴推荐列表（`partnersSource = "off"`）。 |
| **猫派视觉标识** | macOS、Windows、Linux、系统托盘、浏览器扩展与 Web 界面均换用圆润猫派图标，并精简了界面动画。 |
| **用量概览与流量拆解** | 统一了概览与请求页的 KPI 指标条，提供首字耗时（TTFT）趋势、**流量**堆叠柱图（`↑ 上行 · ↓ 下行`）、实时网关速率以及可展开的**发往上游**拆解（会话内容、工具定义、系统提示词、图像、未测量）。 |
| **便携数据目录** | 在 **设置 → 通用 → 数据目录** 中可以在默认路径（`~/.config/moepie`）和程序旁的便携目录 `data/` 之间切换，支持 SHA-256 校验事务迁移、旧版 `~/.config/magpie` 自动迁移和技能符号链接自动重连（详见 [docs/data-directory.md](docs/data-directory.md)）。 |
| **跨 Agent 检索与扩展能力** | 支持跨 Agent 全文搜索会话（`moepie sessions search` 与本地 MCP）、账号/API key 定时暂停、Azure Blob 同步、本地隐私过滤模型 GPU 选择、OpenCode Go/Zen 以及 Antigravity ACP 直连模式。 |
| **多平台打包与自动更新** | 内置更新器直接从 `lingqiqi5211/moepie` Releases 拉取更新与 `SHA256SUMS` 校验，并提供 Arch Linux pacman 软件源（`[moepie]` / `[moepie-aarch64]`）与多架构 Docker 镜像（`ghcr.io/lingqiqi5211/moepie`）。 |

`moepie` 保留了上游的核心协议与兼容入口，方便直接复用现有工具链和社区插件。本地网关默认监听 `127.0.0.1:3425`，`OPENAI_API_KEY=magpie`、`/v1/magpie/...` 路径、`MAGPIE_*` 环境变量、`magpie://` 导入链接和 `@magpie-community/*` 插件都能直接工作；原本存放在 `~/.config/magpie` 的配置会在启动时自动迁移到 `~/.config/moepie`。

## 快速开始

### 1. 安装

| 方式 | 适用平台 | 获取与安装 |
| :-- | :-- | :-- |
| **GitHub Releases** | macOS / Windows / Linux / Termux | 从 [Releases](https://github.com/lingqiqi5211/moepie/releases/latest) 下载桌面版（`moepie-darwin-<arch>.dmg`、`moepie-windows-<arch>.exe`、`moepie-linux-<arch>`）或纯终端版（`moepie-cli-<os>-<arch>`，含 `android/arm64`），配合 `SHA256SUMS` 校验完整性 |
| **Arch Linux** | x86_64 / ARM64 | 添加 `[moepie]` 或 `[moepie-aarch64]` 软件源后用 `pacman` 安装 `moepie-bin` 或 `moepie-cli-bin`（详见 [Arch Linux](#arch-linux)） |
| **Docker** | 服务器 / NAS | 运行多架构镜像 `ghcr.io/lingqiqi5211/moepie`（详见 [Docker](#docker)） |
| **源码编译** | Go 1.25 及以上环境 | 克隆本仓库后通过 `make` 编译（命令见下方） |

> 发布版内置自动更新，元数据与 `SHA256SUMS` 均从 `lingqiqi5211/moepie` Releases 拉取。macOS 发布包在未配置签名证书时采用 ad-hoc 签名，首次打开如果触发系统拦截提示，须在「系统设置 → 隐私与安全性」里手动允许运行。另外因为 `go.mod` 沿用了上游模块路径，从源码编译时请直接克隆仓库并用 `make`，不要使用 `go install`。

```sh
git clone https://github.com/lingqiqi5211/moepie.git
cd moepie
make build   # 桌面版，输出 ./moepie
make cli     # 纯终端版（无需 GTK / WebView），输出 ./moepie
```

### 2. 添加服务商并选模型

打开 `moepie`，进入 **供应商 → 添加供应商**，选好预设粘贴 API key，或者登录已有订阅。接着在 **Agent** 页面为每个已检测到的 Agent 选定模型或路由组，重开一个新会话即可生效。

也可以全部在终端里完成：

```sh
moepie provider add deepseek sk-…              # 预设只需填 API key
moepie claude deepseek/deepseek-v3.2            # Claude Code 用 DeepSeek
moepie codex moonshot/kimi-k2.5                 # Codex 用 Kimi
moepie group add "Daily coding" models=claude/claude-sonnet-4-6,copilot/claude-sonnet-4.6 routing=smart
moepie claude group/daily-coding                # 在多个订阅账号之间自动切换
moepie save work && moepie use work             # 保存并切换方案
moepie quota                                    # 查看所有套餐与账号余量
moepie sessions search "timeout"                # 跨 Agent 全文搜索会话历史
moepie tui                                      # 在终端里打开完整界面
```

`moepie` 会读取本机已登录 Agent 的凭据文件（如 Claude Code、Codex 的配置或系统钥匙串）来自动发现订阅。如果你不希望它读取这些登录状态，可以在 **设置 → 隐私** 里关闭「订阅账号」，或运行 `moepie accounts discovery off`（`on` 可重新打开）；临时单次关闭可以加环境变量 `MAGPIE_NO_ACCOUNTS=1`。关闭订阅发现后，API key 类型的服务商不受影响。

## 支持的 Agent

<table>
<tr><td>

Claude Code · Claude Desktop · Claude Science · Codex · Gemini CLI · Antigravity · Antigravity CLI · OpenCode · OpenChamber · MiMo Code · DevEco Code · Pi · oh-my-pi · StepCode · MothX · PenguinHarness · Aside · OmO · Prime Agent · Goose · Cursor CLI · Cursor Private Inference · Zed · VS Code Chat · VS Code Insiders · VSCodium Chat · Zoo Code · JetBrains Air · Copilot (JetBrains) · Copilot CLI · Crush · DeepSeek Harness · Reasonix Studio · Command Code · fx · Devin · Hermes Agent · Mister Morph · Kimi Code · jcode · Qwen Code · Muse Code · Empryo · MiniMax Code · Droid · Cline · Qoder · Qoder CN · Grok Build · Grok App · ZCode · WorkBuddy · WorkBuddy AI · CodeBuddy · Pencil · OpenPencil · NewMax · Raycast · Kiro Crew · T3 Code · OpenHanako · AtomCode · Snow CLI · Alma · Cindy · Lody · AionUi · Ante · AstrBot · QwenPaw · OpenClaw

</td></tr>
</table>

`moepie` 只会列出你电脑上实际安装的 Agent；部分 Agent 的接入细节见[参考文档（英文）](docs/reference.md#notes-on-some-agents)。其他只要支持自定义 base URL 的工具都可以直接接入本地网关（兼容沿用 `magpie` 作为默认认证占位键）：

```sh
export OPENAI_BASE_URL=http://127.0.0.1:3425/v1     OPENAI_API_KEY=magpie
export ANTHROPIC_BASE_URL=http://127.0.0.1:3425     ANTHROPIC_API_KEY=magpie
export GOOGLE_GEMINI_BASE_URL=http://127.0.0.1:3425 GEMINI_API_KEY=magpie
```

## 整体架构

`127.0.0.1:3425` 上的本地网关同时支持 OpenAI Chat、OpenAI Responses、Anthropic Messages 和 Gemini 四种协议，并负责流式输出、工具调用与推理字段的跨协议互转。

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/img/architecture-zh-dark.svg">
  <img src="docs/img/architecture-zh.svg" alt="moepie 整体架构：你的 Agent 把请求发到 127.0.0.1:3425 上的 moepie 网关，经路由组与插件发往 API key、订阅和本地模型">
</picture>

## 核心功能

### 任意模型，任意 Agent

点一下模型栏就能打开可搜索列表，里面按厂商分组列出所有已添加服务商的模型（`provider/model`）。选中后，`moepie` 会以原子方式只改写该 Agent 配置文件里对应的字段，原有的注释、顺序和格式保持不变。你可以把所有 Agent 的当前组合存成一份**方案**（例如「日常开发」「省钱模式」），需要时一键整体切换；每个 Agent 也可以维护自己的常用模型短名单，保存方案时会一并记录。

### 供应商、订阅与路由组

- **API 与本地模型**：内置预设覆盖 Anthropic、OpenAI、Google Gemini、Google Vertex AI、Amazon Bedrock（runtime 与 Mantle）、DeepSeek、Kimi、智谱 GLM、MiniMax、阶跃星辰、通义千问、百度千帆、腾讯云、华为云 MaaS、火山方舟、Mistral、Groq、Nous Portal、xAI、OpenRouter、OpenCode Go / Zen、Together、Fireworks、硅基流动、NVIDIA NIM、魔搭、Ollama、LM Studio 以及任意兼容 OpenAI 或 Anthropic 接口的地址。模型列表直接向厂商拉取，并用 [models.dev](https://models.dev) 补全显示名称与推理档位。
- **订阅账号池**：`moepie` 可以把本机已登录的订阅包装成统一服务商供其他 Agent 调用，支持 Claude、ChatGPT / Codex、GitHub Copilot、Gemini（Code Assist）、Antigravity（含 `agy-cli` ACP 直连模式）、Grok 以及 npm 上的 OpenCode 登录插件和 pi 包。单个订阅支持添加多个账号，并可设置独立代理、定时暂停与每日预热。
- **路由组**：把多个模型打包成一个供 Agent 选择的入口（如 `group/daily-coding`），网关会按策略在成员的账号和密钥之间分配请求，并在提示词缓存有效期内尽量让同一会话停留在原账号上：

| 模式 | 调度规则 |
| :-- | :-- |
| **`smart`** | 在仍有余量的订阅里优先使用最快重置的账号，减少重置前的额度浪费 |
| **`order`** | 优先使用排在最前的模型，无法响应时再顺位切到下一个 |
| **`rotate`** | 每轮请求依次轮换下一个成员 |
| **`usage`** | 优先使用近期用量最少的成员 |
| **`pace`** | 优先使用距离重置前每小时剩余周额度最多的账号 |

路由组支持嵌套，也可以启用**意图路由**，由你指定的小模型读取每轮提问并把复杂编码、修测试或简单问答自动分流到对应模型。

### 用量、花费与请求流量分析

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/img/usage-zh-dark.png">
  <img src="docs/img/usage-zh-light.png" width="900" alt="moepie 用量请求页：展示 KPI 卡片、发往上游字节构成拆解、实时网关速率和按小时统计的流量堆叠图">
</picture>

| 能力 | 说明 |
| :-- | :-- |
| **Token、缓存与速度** | 统计输入/输出 token、缓存读写命中率、推理 token、吐字速度（token/秒）、平均首字耗时（TTFT），按官方或自定义价格换算美元与人民币花费 |
| **请求流量与发往上游拆解** | 按小时统计的**流量**堆叠图（`↑ 上行 · ↓ 下行`）、实时网关速率、图片文件节省流量，以及可点击展开的**发往上游**字节构成（会话内容、工具定义、系统提示词、图像、未测量）与 Agent / 模型排行 |
| **额度监控** | 集中展示各个 API key、订阅套餐和账号的余量与重置倒计时（`moepie quota`），窗口快重置且剩余较多时发出提醒 |
| **会话与全文检索** | 汇总多个 Agent 的会话记录与花费，支持一键在终端重开，并可通过 `moepie sessions search` 或本地 MCP 跨 Agent 全文搜索 |
| **上下文与账单** | 查看单次请求的上下文窗口占用和缓存来源，按账号与上游 key 汇总账单，并支持 OTLP 导出 |

### 隐私脱敏

Agent 常会把读到的 `.env`、配置文件或带 token 的日志塞进提示词。在 **设置 → 隐私** 打开隐私脱敏后，请求离开电脑前，`moepie` 会在本地把匹配的敏感值替换成稳定占位符（如 `{{API_KEY_k3v9x2mq}}`），上游流式回复和工具调用参数返回后再还原成原值，对话上下文、提示词缓存和 thinking 签名都不会被打断。

脱敏功能默认关闭。识别手段包括内置规则（API key、私钥、token、邮箱以及通过校验位的卡号与证件号）和可选的本地模型（约 1.6 GB，支持 CPU 或在设置里指定 GPU），命中后可按策略执行 **脱敏**、**提醒** 或 **拦截**。原值只存放在内存里，脱敏模块异常时网关会返回 503 拦截请求而不会明文放出；每次改写都能在 **观测 › 脱敏** 里左右对照查看。因为模型只看得到占位符而看不到原值，需要排查某个密钥或 token 本身内容时，要先把该值加入 **从不脱敏** 白名单。

### 插件与网关中间件

```sh
moepie plugin add opencode-gemini-auth   # npm 上的 OpenCode 登录插件
moepie plugin add pi-antigravity         # pi 包，命令相同
moepie plugin login google-plugin        # 在 moepie 里完成插件登录流程
```

插件运行在 [Bun](https://bun.sh) 上（首次使用时自动下载），兼容 `@magpie-community/*` 插件生态。插件也可以注册 JavaScript **网关中间件**，通过 `onRequest`、`onEvent` 和 `onResponse` 改写或拦截请求与流式响应；钩子抛错或超时时，网关会把原请求照常放行。

```js
// alias.middleware.js — moepie plugin add ./alias.middleware.js
export function onRequest(body, ctx) {
  if (body.model === "fast") return { ...body, model: "deepseek/deepseek-chat" };
}
```

<details>
<summary><b>现成的社区中间件</b>（兼容 <a href="https://github.com/QuantumNous/new-api">New API</a> 常用渠道配置格式）</summary>

<br>

| 包 | 作用 |
| :-- | :-- |
| `param-override` | 按条件设置、删除、移动或改写请求字段，或拦截指定请求 |
| `model-map` | 发往上游时映射模型名称，返回给客户端时保持原请求名 |
| `system-prompt` | 为全局或指定 Agent、模型的请求追加系统提示词 |
| `word-guard` | 在提示词和回复里拦截或屏蔽敏感词 |
| `think-tags` | 剥离回复中的 `<think>…</think>` 标签，或把 `reasoning_content` 包装为标签 |

```sh
moepie plugin add @magpie-community/middleware-model-map
moepie plugin options model-map '{"mapping": {"fast": "deepseek/deepseek-chat"}}'
```

</details>

### 共享、同步与资料库

| 能力 | 说明 |
| :-- | :-- |
| **局域网共享与网关密钥** | 开启局域网共享后，可给不同客户端签发独立网关 key，配置日/周/月 token 与费用上限、允许模型范围、短期 TTL 密钥及 CI OIDC 换签 |
| **远程网关** | 笔记本可以直接使用台式机或服务器上 `moepie` 托管的服务商、账号与路由组，同时继续管理本机 Agent |
| **Docker 部署** | 在服务器或 NAS 上运行 `ghcr.io/lingqiqi5211/moepie`，通过浏览器管理配置 |
| **加密备份与多端同步** | 支持带口令加密的本地备份文件，以及 WebDAV、S3 兼容存储、加密 GitHub 仓库和 Azure Blob 多机同步 |
| **数据目录迁移** | 支持在 `~/.config/moepie` 和程序旁便携目录 `data/` 间带校验迁移（详见 [docs/data-directory.md](docs/data-directory.md)） |
| **资料库（Library）** | 统一维护指令、MCP 服务器、Skills 与子代理，按各 Agent 格式写入并在迁移数据目录后自动重连技能符号链接 |
| **内置工具与 WSL** | 为任意模型提供联网搜索 MCP（Tavily、Brave、Exa、Firecrawl、You.com、DeepSeek、豆包、元宝、SearXNG）、生图/视频 MCP、Agent CLI 版本检测，以及 Windows 下的 WSL 发行版 Agent 接入 |

## Arch Linux

在 `/etc/pacman.conf` 中添加 `[moepie]` 软件源：

```ini
[moepie]
Server = https://github.com/lingqiqi5211/moepie/releases/latest/download
SigLevel = Optional TrustAll
```

Arch Linux ARM（`aarch64`）请改为 `[moepie-aarch64]`：

```ini
[moepie-aarch64]
Server = https://github.com/lingqiqi5211/moepie/releases/latest/download
SigLevel = Optional TrustAll
```

- 桌面版：`sudo pacman -Syu moepie/moepie-bin`
- 纯终端版：`sudo pacman -Syu moepie/moepie-cli-bin`

Arch Linux ARM 请将命令里的 `moepie/` 替换为 `moepie-aarch64/`。

## Docker

`moepie` 的服务器镜像发布在 `ghcr.io/lingqiqi5211/moepie`，支持 `linux/amd64` 和 `linux/arm64`。正式版镜像带有 `latest`、`0.1` 与 `0.1.N` 标签，需要跟踪 `main` 分支最新提交时可拉取 `edge` 标签。

```sh
docker run -d --name moepie --restart unless-stopped \
  -p 127.0.0.1:3425:3425 -p 127.0.0.1:3430:3430 \
  -e MAGPIE_WEB_KEY=$(openssl rand -hex 16) \
  -v moepie-config:/config \
  ghcr.io/lingqiqi5211/moepie:latest web --addr 0.0.0.0:3430 --no-open
docker logs moepie
```

容器内执行 `moepie` 和 `magpie` 指向同一个二进制程序。端口映射、`/config` 数据卷与环境变量说明和上游 [Docker 文档](https://usemagpie.ai/docs/zh/docker)一致，只需把镜像名替换为 `ghcr.io/lingqiqi5211/moepie`。

## 文档

| 文档 | 内容 |
| :-- | :-- |
| **[分支说明](docs/fork.md)**（英文） | `moepie` 的上游同步策略、发布流程、Arch 打包与兼容约定 |
| **[数据目录与迁移](docs/data-directory.md)**（英文） | 默认目录与便携 `data/` 目录、事务迁移与恢复契约 |
| **[完整参考](docs/reference.md)**（英文） | Agent 清单、服务商选项、网关接口、CLI 命令与配置文件路径 |
| **[集成指南](docs/integrating.md)**（英文） | 外部工具与导入链接接入说明 |
| **[上游通用指南](https://usemagpie.ai/docs/zh/start)** | [插件](https://usemagpie.ai/docs/zh/plugins)、[意图路由](https://usemagpie.ai/docs/zh/intent)、[远程模式](https://usemagpie.ai/docs/zh/remote) 与 [Docker](https://usemagpie.ai/docs/zh/docker) 文档（原文沿用上游 `magpie` 名称与镜像） |

## 隐私与遥测

你的提示词、回复、API key 和账号凭据只会发往你自己配置的服务商；打开[隐私脱敏](#隐私脱敏)后，命中的敏感值在发出前就会在本地替换掉。

`moepie` 默认关闭了上游内置的合作伙伴与赞助商推荐功能，默认不会拉取上游合作伙伴列表，也不会上报合作伙伴展示或点击计数。

GitHub Releases 分发的正式构建保留了上游的每日匿名使用心跳（发往 PostHog），上报内容包含一个随机 ID、应用版本、操作系统以及内置 Agent、服务商和模型的 ID（自行添加的自定义服务商只记作 `custom`），不包含名称、URL、账号、密钥、提示词或具体用量。这条匿名心跳只在正式发布版里生效，从源码自行编译时默认不会发送。使用正式版时，你可以在 **设置 → 隐私** 里随时关掉，也可以设置环境变量 `DO_NOT_TRACK=1` 或 `MAGPIE_NO_STATS=1` 将其停用。如果插件、导入链接或资料库引用了外部图标，客户端会经由 `usemagpie.ai/api/icon` 代理获取图片，第三方图标源不会看到你的真实 IP。详细字段与开关说明见[参考文档（英文）](docs/reference.md#counting-users)。

## 反馈与参与

遇到问题、希望补充模型或想提交改进，欢迎直接在 [lingqiqi5211/moepie](https://github.com/lingqiqi5211/moepie/issues) 提交 Issue 或发起 Pull Request。

<a href="https://star-history.com/#lingqiqi5211/moepie&Date">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="https://api.star-history.com/svg?repos=lingqiqi5211/moepie&type=Date&theme=dark">
    <img src="https://api.star-history.com/svg?repos=lingqiqi5211/moepie&type=Date" width="600" alt="moepie Star History">
  </picture>
</a>

## 上游与许可证

本项目基于 [MIT 许可证](LICENSE) 开源。

`moepie` 派生自 [yetone/magpie](https://github.com/yetone/magpie)（MIT 许可证），构建产物保留原有的版权与第三方声明。关于本分支如何挑选合并上游补丁以及维护差异，见 [docs/fork.md](docs/fork.md)。
