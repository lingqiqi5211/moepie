<div align="center">

<a href="https://github.com/lingqiqi5211/moepie"><img src="site/public/img/icon-256.png" width="112" alt="moepie"></a>

# moepie

### Every agent's model. One local gateway.

**Claude Code on Kimi. Codex on DeepSeek. Gemini CLI on GLM. OpenCode on your ChatGPT plan.**<br>
Switch models from the menu bar, desktop window, terminal TUI, or browser.<br>
One local gateway serves every agent and automatically moves to your next account when a quota runs out.<br>
A maintained fork of [yetone/magpie](https://github.com/yetone/magpie) with Cat-Pie branding, a portable data directory, traffic breakdown analytics, and built-in sponsor promotions turned off by default.

[![Release](https://img.shields.io/github/v/release/lingqiqi5211/moepie?label=release&color=111111)](https://github.com/lingqiqi5211/moepie/releases/latest) [![Stars](https://img.shields.io/github/stars/lingqiqi5211/moepie?style=flat&color=111111)](https://github.com/lingqiqi5211/moepie/stargazers) [![Docker](https://img.shields.io/badge/Docker-ghcr.io-2496ED?logo=docker&logoColor=white)](#docker) [![License](https://img.shields.io/badge/license-MIT-111111)](LICENSE)<br>
![macOS](https://img.shields.io/badge/macOS-000000?logo=apple&logoColor=white) ![Windows](https://img.shields.io/badge/Windows-0078D4?logo=windows&logoColor=white) ![Linux](https://img.shields.io/badge/Linux-FCC624?logo=linux&logoColor=black) ![Docker](https://img.shields.io/badge/Docker-2496ED?logo=docker&logoColor=white) ![Termux](https://img.shields.io/badge/Termux-000000?logo=android&logoColor=white)

**[Releases](https://github.com/lingqiqi5211/moepie/releases/latest)** &nbsp;·&nbsp; **[What's different](#whats-different-in-moepie)** &nbsp;·&nbsp; **[Quick start](#quick-start)** &nbsp;·&nbsp; **[Fork notes](docs/fork.md)** &nbsp;·&nbsp; **[Reference](docs/reference.md)** &nbsp;·&nbsp; **English** · [简体中文](README.zh-CN.md)

<br>

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/img/agents-dark.png">
  <img src="docs/img/agents-light.png" width="900" alt="moepie Agents page showing Claude Code, Codex, Gemini CLI, OpenCode, Antigravity CLI, Pi, and Goose configured from one list">
</picture>

</div>

<br>

## Why moepie

Coding agents each store their models in separate config files, formats, keys, and base URLs, and a paid subscription usually works inside one agent only. `moepie` brings all of them behind one desktop app and one local gateway:

- **One list for every agent**: pick any model or routing group and `moepie` atomically updates only the relevant config keys, keeping your comments, ordering, and formatting intact.
- **One provider everywhere**: use API keys, local models (Ollama, LM Studio), or the Claude, ChatGPT, Copilot, Gemini, and Grok subscriptions already signed in on your machine across every supported agent.
- **Keep working when quotas run out**: when an account hits a rate limit or quota cap, the gateway fails over to the provider's next account or moves down a routing group so the agent never sees an error. If only one account is configured with no routing group, upstream errors pass straight back to the agent.
- **Keep secrets on your machine**: turn on Privacy masking in **Settings → Privacy** (off by default) to replace keys, passwords, and emails with stable local placeholders before requests leave your computer and restore them in streamed replies and tool calls.

Runs on macOS, Windows, and Linux (menu bar, desktop window, TUI, web UI, and CLI), in Docker, and on Termux.

## What's different in moepie

`moepie` tracks upstream [yetone/magpie](https://github.com/yetone/magpie) selectively rather than mirroring every commit blindly, and adds several fork-specific improvements:

| Area | What moepie ships |
| :-- | :-- |
| **Clean defaults** | Built-in sponsor and partner promotions are disabled by default (`partnersSource = "off"`). |
| **Cat-Pie branding** | Rounded Cat-Pie ("猫派") icon set across macOS, Windows, Linux, tray, browser extension, and web UI, paired with lightweight UI animations. |
| **Usage & traffic analytics** | Unified Overview & Requests KPI strip, First-token (TTFT) trend, **Traffic** stacked chart (`↑ up · ↓ down`), live gateway rate, and clickable **Sent upstream** breakdown (Conversation, Tool definitions, System prompt, Images, Not measured). |
| **Portable data directory** | Switch between `~/.config/moepie` and portable `data/` beside the executable in **Settings → General → Data directory** with SHA-256 verified transactional moves, automatic migration from legacy `~/.config/magpie`, and automatic skill symlink relinking ([docs/data-directory.md](docs/data-directory.md)). |
| **Cross-agent search & extras** | Full-text session search across agents (`moepie sessions search` & local MCP), timed account/key pause, Azure Blob sync, GPU selection for local Privacy Filter, OpenCode Go/Zen support, and Antigravity ACP direct mode. |
| **Packaging & self-updates** | Built-in updater fetches releases and `SHA256SUMS` from `lingqiqi5211/moepie`, alongside official Arch Linux pacman repositories (`[moepie]` / `[moepie-aarch64]`) and multi-arch Docker images (`ghcr.io/lingqiqi5211/moepie`). |

To keep existing tooling and community plugins working without friction, `moepie` intentionally preserves upstream protocol compatibility: the local gateway still listens on `127.0.0.1:3425`, `OPENAI_API_KEY=magpie` / `/v1/magpie/...` routes, `MAGPIE_*` environment variables, `magpie://` import links, and `@magpie-community/*` plugins all work as-is. Existing `~/.config/magpie` data is migrated automatically to `~/.config/moepie` on startup.

## Quick start

### 1. Install

| Method | Targets | How to get it |
| :-- | :-- | :-- |
| **GitHub Releases** | macOS, Windows, Linux, Termux | Download desktop builds (`moepie-darwin-<arch>.dmg`, `moepie-windows-<arch>.exe`, `moepie-linux-<arch>`) or terminal-only builds (`moepie-cli-<os>-<arch>`, incl. `android/arm64`) from [Releases](https://github.com/lingqiqi5211/moepie/releases/latest) and verify against `SHA256SUMS`. |
| **Arch Linux** | x86_64, ARM64 | Add the `[moepie]` or `[moepie-aarch64]` pacman repository and install `moepie-bin` or `moepie-cli-bin` (see [Arch Linux](#arch-linux)). |
| **Docker** | Servers, NAS | Run the multi-arch image `ghcr.io/lingqiqi5211/moepie` (see [Docker](#docker)). |
| **Build from source** | Any platform with Go 1.25+ | Clone this repository and build with `make` (see below). |

> Release builds self-update directly from `lingqiqi5211/moepie` Releases with `SHA256SUMS` verification. macOS builds use ad-hoc signing unless signing secrets are configured, so macOS Gatekeeper may ask you to allow the app under **System Settings → Privacy & Security** on first launch. Because `go.mod` retains the upstream module path, build from source by cloning the repository instead of running `go install`:

```sh
git clone https://github.com/lingqiqi5211/moepie.git
cd moepie
make build   # desktop app -> ./moepie
make cli     # terminal-only build (no GTK/WebView) -> ./moepie
```

### 2. Add a provider and pick models

Open `moepie`, go to **Providers → Add provider**, choose a preset and paste an API key (or sign in to a subscription). Then open **Agents**, pick a model or routing group for each detected agent, and start a new session.

Or configure everything from the terminal:

```sh
moepie provider add deepseek sk-…              # a preset needs only the key
moepie claude deepseek/deepseek-v3.2            # Claude Code on DeepSeek
moepie codex moonshot/kimi-k2.5                 # Codex on Kimi
moepie group add "Daily coding" models=claude/claude-sonnet-4-6,copilot/claude-sonnet-4.6 routing=smart
moepie claude group/daily-coding                # fail over across subscriptions
moepie save work && moepie use work             # save and switch profiles
moepie quota                                    # check remaining quota across plans
moepie sessions search "timeout"                # full-text search across agent sessions
moepie tui                                      # full interface inside a terminal
```

`moepie` detects subscriptions your agents are signed in to by reading their local sign-in files or system keychain. To disable automatic subscription discovery, turn off **Settings → Privacy → Subscription accounts** or run `moepie accounts discovery off` (`on` re-enables it). For a single run, pass `MAGPIE_NO_ACCOUNTS=1`. API-key providers work either way.

## Supported agents

<table>
<tr><td>

Claude Code · Claude Desktop · Claude Science · Codex · Gemini CLI · Antigravity · Antigravity CLI · OpenCode · OpenChamber · MiMo Code · DevEco Code · Pi · oh-my-pi · StepCode · MothX · PenguinHarness · Aside · OmO · Prime Agent · Goose · Cursor CLI · Cursor Private Inference · Zed · VS Code Chat · VS Code Insiders · VSCodium Chat · Zoo Code · JetBrains Air · Copilot (JetBrains) · Copilot CLI · Crush · DeepSeek Harness · Reasonix Studio · Command Code · fx · Devin · Hermes Agent · Mister Morph · Kimi Code · jcode · Qwen Code · Muse Code · Empryo · MiniMax Code · Droid · Cline · Qoder · Qoder CN · Grok Build · Grok App · ZCode · WorkBuddy · WorkBuddy AI · CodeBuddy · Pencil · OpenPencil · NewMax · Raycast · Kiro Crew · T3 Code · OpenHanako · AtomCode · Snow CLI · Alma · Cindy · Lody · AionUi · Ante · AstrBot · QwenPaw · OpenClaw

</td></tr>
</table>

`moepie` shows only the agents installed on your machine; agent-specific setup notes live in the [reference](docs/reference.md#notes-on-some-agents). Any other tool that accepts a custom base URL can talk to the local gateway too (keeping `magpie` as the default placeholder key for compatibility):

```sh
export OPENAI_BASE_URL=http://127.0.0.1:3425/v1     OPENAI_API_KEY=magpie
export ANTHROPIC_BASE_URL=http://127.0.0.1:3425     ANTHROPIC_API_KEY=magpie
export GOOGLE_GEMINI_BASE_URL=http://127.0.0.1:3425 GEMINI_API_KEY=magpie
```

## How it fits together

The local gateway at `127.0.0.1:3425` speaks OpenAI Chat, OpenAI Responses, Anthropic Messages, and Gemini, translating streaming output, tool calls, and reasoning fields across them.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/img/architecture-dark.svg">
  <img src="docs/img/architecture.svg" alt="How moepie fits together: your agents send requests to the moepie gateway at 127.0.0.1:3425, which routes them through routing groups and plugins to your API keys, subscriptions, and local models.">
</picture>

## Core capabilities

### Any model, any agent

Click any model field to open a searchable list grouped by maker, listing every model across your configured providers as `provider/model`. `moepie` rewrites each agent's config file atomically while preserving comments, ordering, and formatting. **Profiles** save your entire multi-agent layout (such as "Daily", "Budget", or "Deep focus") and restore it in one click, including per-agent model shortlists.

### Providers, subscriptions, and routing groups

- **API & local providers**: presets include Anthropic, OpenAI, Google Gemini, Google Vertex AI, Amazon Bedrock (runtime and Mantle), DeepSeek, Kimi, Zhipu GLM, MiniMax, StepFun, Qwen, Baidu Qianfan, Tencent Cloud, Huawei Cloud MaaS, Volcengine Ark, Mistral, Groq, Nous Portal, xAI, OpenRouter, OpenCode Go & Zen, Together, Fireworks, SiliconFlow, NVIDIA NIM, ModelScope, Ollama, LM Studio, and any OpenAI- or Anthropic-compatible endpoint. Model catalogs sync from vendors and enrich names and reasoning tiers from [models.dev](https://models.dev).
- **Subscriptions**: expose Claude, ChatGPT / Codex, GitHub Copilot, Gemini (Code Assist), Antigravity (including ACP direct mode via `agy-cli`), Grok, and npm OpenCode auth plugins or pi packages to every agent. Add multiple accounts per subscription with per-account proxies, timed pause, and daily warm-up.
- **Routing groups**: combine multiple models behind one entry such as `group/daily-coding`. The gateway distributes requests across keys and accounts while keeping active conversations sticky to preserve prompt caches:

| Mode | Behavior |
| :-- | :-- |
| **`smart`** | Among subscriptions with quota left, prefer the one resetting soonest to minimize unused reset waste |
| **`order`** | Use the first member until it cannot answer, then move to the next |
| **`rotate`** | Advance to the next member on each turn |
| **`usage`** | Prefer the least-used member first |
| **`pace`** | Prefer the account with the highest remaining weekly quota per hour until reset |

Groups can nest inside groups, and **Intent routing** lets a small classifier model inspect each new turn so complex tasks route to stronger models while quick questions go to cheaper ones.

### Usage, cost, and traffic analytics

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/img/usage-dark.png">
  <img src="docs/img/usage-light.png" width="900" alt="moepie Usage Requests view showing KPI cards, Sent upstream byte breakdown, live gateway rate, and hourly Traffic chart">
</picture>

| Feature | Details |
| :-- | :-- |
| **Tokens, cache & speed** | Input/output tokens, cache read/write hit rates, reasoning tokens, streaming speed (`tok/s`), average TTFT, and list/custom pricing in USD or CNY |
| **Traffic & Sent upstream** | Hourly **Traffic** stacked chart (`↑ up · ↓ down`), live gateway throughput, image-file savings, and clickable **Sent upstream** breakdown (Conversation, Tool definitions, System prompt, Images, Not measured) ranked by agent and model |
| **Quotas** | Balances and quota reset windows across keys, subscriptions, and accounts (`moepie quota`), with unused-window reminders |
| **Sessions** | Cross-agent session ledger with per-session cost, one-click terminal reopen, and full-text search via `moepie sessions search` or local MCP |
| **Context & bills** | Per-request context window fill & cache breakdown, account/key billing views, and OTLP telemetry export |

### Privacy masking

Agents regularly pull `.env` files, configs, and logs into prompts. With masking enabled in **Settings → Privacy** (off by default), `moepie` replaces matched secrets with consistent local placeholders such as `{{API_KEY_k3v9x2mq}}` before requests leave your computer and restores the original values across streamed text and tool-call arguments.

- **Rule + optional local model detection**: deterministic rules catch API keys, private keys, tokens, emails, and checksum-valid card/ID numbers; an optional local model (~1.6 GB, running on CPU or a selected GPU) catches names, addresses, and passwords rules miss.
- **In-memory only & fail-closed**: real secret values never touch disk. If masking is enabled and fails to execute, requests are blocked (`503`) rather than leaked unmasked. Every change is auditable side-by-side in **Insights › Masking**, with **Mask**, **Warn**, and **Block** policies.
- **Trade-off**: because the model sees placeholders instead of raw values, add any token you specifically want the model to inspect under **Never mask**.

### Plugins and gateway middleware

```sh
moepie plugin add opencode-gemini-auth   # OpenCode auth plugin from npm
moepie plugin add pi-antigravity         # pi package, same command
moepie plugin login google-plugin        # run its sign-in flow inside moepie
```

Plugins run on [Bun](https://bun.sh) (downloaded automatically on first use) and remain compatible with `@magpie-community/*` packages. Plugins can also register JavaScript **gateway middleware** (`onRequest`, `onEvent`, `onResponse`); if a hook throws or times out, the request continues unmodified.

```js
// alias.middleware.js — moepie plugin add ./alias.middleware.js
export function onRequest(body, ctx) {
  if (body.model === "fast") return { ...body, model: "deepseek/deepseek-chat" };
}
```

<details>
<summary><b>Ready-made middleware</b> (compatible with <a href="https://github.com/QuantumNous/new-api">New API</a> channel rules)</summary>

<br>

| Package | What it does |
| :-- | :-- |
| `param-override` | Set, delete, move, or conditionally rewrite request fields, or reject matching requests |
| `model-map` | Forward a model under a different upstream name while keeping the requested name in replies |
| `system-prompt` | Inject a custom system prompt globally or per agent/model |
| `word-guard` | Reject or mask sensitive words in prompts and replies |
| `think-tags` | Strip `<think>…</think>` from replies or wrap `reasoning_content` in tags |

```sh
moepie plugin add @magpie-community/middleware-model-map
moepie plugin options model-map '{"mapping": {"fast": "deepseek/deepseek-chat"}}'
```

</details>

### Sharing, sync, and library

| Feature | Details |
| :-- | :-- |
| **LAN sharing & gateway keys** | Share your gateway on the local network with named keys, per-key token/cost budgets, model/account scopes, short-lived TTL keys, and CI OIDC token exchange |
| **Remote gateway** | Let a laptop share providers, accounts, and routing groups hosted on another machine while still managing its own local agents |
| **Docker** | Run `ghcr.io/lingqiqi5211/moepie` on a server or NAS and manage everything over the web UI |
| **Encrypted backup & sync** | Passphrase-sealed backups to a file or multi-machine sync via WebDAV, S3-compatible storage, encrypted GitHub repositories, or Azure Blob Storage |
| **Data directory** | Move between `~/.config/moepie` and portable `data/` beside the app with verified migration ([docs/data-directory.md](docs/data-directory.md)) |
| **Library** | Author instructions, MCP servers, skills, and subagents once; `moepie` writes them into each agent's format and automatically relinks managed skill symlinks after a data-directory move |
| **Tools & WSL** | Built-in web search (`web_search` / `web_fetch` MCP across Tavily, Brave, Exa, Firecrawl, You.com, DeepSeek, Doubao, Yuanbao, SearXNG), image/video MCP tools, agent CLI version checks, and WSL agent wiring on Windows |

## Arch Linux

Add the `moepie` repository to `/etc/pacman.conf`:

```ini
[moepie]
Server = https://github.com/lingqiqi5211/moepie/releases/latest/download
SigLevel = Optional TrustAll
```

On Arch Linux ARM (`aarch64`), use `[moepie-aarch64]` instead:

```ini
[moepie-aarch64]
Server = https://github.com/lingqiqi5211/moepie/releases/latest/download
SigLevel = Optional TrustAll
```

Install the desktop app with `sudo pacman -Syu moepie/moepie-bin`, or the terminal-only build with `sudo pacman -Syu moepie/moepie-cli-bin` (replace `moepie/` with `moepie-aarch64/` on ARM).

## Docker

Multi-arch server images (`linux/amd64`, `linux/arm64`) are published to `ghcr.io/lingqiqi5211/moepie`. Tags `latest`, `0.1`, and `0.1.N` track releases; `edge` tracks `main`.

```sh
docker run -d --name moepie --restart unless-stopped \
  -p 127.0.0.1:3425:3425 -p 127.0.0.1:3430:3430 \
  -e MAGPIE_WEB_KEY=$(openssl rand -hex 16) \
  -v moepie-config:/config \
  ghcr.io/lingqiqi5211/moepie:latest web --addr 0.0.0.0:3430 --no-open
docker logs moepie
```

Inside the container, `moepie` and `magpie` invoke the same binary. Ports, `/config`, and environment variables follow the same layout described in the upstream [Docker guide](https://usemagpie.ai/docs/docker) (substitute `ghcr.io/lingqiqi5211/moepie` as the image).

## Documentation

| Document | Description |
| :-- | :-- |
| **[Fork notes](docs/fork.md)** | How `moepie` tracks upstream, builds releases, packages Arch repos, and maintains compatibility |
| **[Data directory](docs/data-directory.md)** | Default vs portable `data/` mode, verified migration, and recovery contract |
| **[Reference](docs/reference.md)** | Full list of agents, provider options, gateway endpoints, CLI commands, and files |
| **[Integrating](docs/integrating.md)** | Connecting external tools and import links to the gateway |
| **[Upstream guides](https://usemagpie.ai/docs/start)** | General guides for [Plugins](https://usemagpie.ai/docs/plugins), [Intent routing](https://usemagpie.ai/docs/intent), [Remote mode](https://usemagpie.ai/docs/remote), and [Docker](https://usemagpie.ai/docs/docker) *(written for upstream `magpie` names/images)* |

## Privacy and telemetry

Your prompts, replies, API keys, and subscription credentials go only to the providers you configure; with [privacy masking](#privacy-masking) enabled, matched secrets stay on your machine.

- **No partner promotions by default**: `moepie` disables upstream's built-in sponsor/partner promotion feed by default, so it does not fetch partner lists or report partner impression/click counts unless explicitly configured.
- **Anonymous daily ping in release builds**: binaries published via GitHub Releases retain upstream's once-a-day anonymous PostHog ping (a random ID, app version, OS, and built-in agent/provider/model IDs; custom providers are reported only as `custom`; no names, URLs, accounts, keys, prompts, or usage counts). Builds compiled from source never send it. Turn it off anytime in **Settings → Privacy**, or set `DO_NOT_TRACK=1` or `MAGPIE_NO_STATS=1`.
- **Icon proxy**: external icons referenced by plugins, import links, or library items may be fetched via `usemagpie.ai/api/icon` so upstream hosts do not see your IP address. See the [reference](docs/reference.md#counting-users) for details.

## Feedback and contributing

Bug reports, feature ideas, and pull requests are welcome on **[lingqiqi5211/moepie](https://github.com/lingqiqi5211/moepie/issues)**.

<a href="https://star-history.com/#lingqiqi5211/moepie&Date">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="https://api.star-history.com/svg?repos=lingqiqi5211/moepie&type=Date&theme=dark">
    <img src="https://api.star-history.com/svg?repos=lingqiqi5211/moepie&type=Date" width="600" alt="moepie Star History">
  </picture>
</a>

## Upstream and license

Released under the [MIT License](LICENSE).

`moepie` is a fork of [yetone/magpie](https://github.com/yetone/magpie) (MIT License) and retains original copyright and third-party notices in all builds. See [docs/fork.md](docs/fork.md) for fork maintenance and upstream cherry-picking notes.
