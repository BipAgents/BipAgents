<p align="center">English · <a href="README.fr.md">Français</a></p>

<p align="center"><picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/github/bipagents-en-dark.png">
    <img src="docs/github/bipagents-en-light.png" width="100%" alt="BipAgents — A table for two?">
</picture></p>

<p align="center"><strong>Personal AI agents for iPhone, iPad and Android.</strong><br>Run them on your computer or in a private space in Europe.</p>

<p align="center"><a href="https://bipagents.com/demo/">Watch the demo</a> · <a href="#get-started">Get started</a> · <a href="https://bipagents.com/">bipagents.com</a></p>

## What your Bips can do

“Find a table for two on Friday.” Your Bip checks availability and lets you pick a time before booking.

<p align="center">
  <img src="site/src/bipagents/shots/home-en.jpg" width="31%" alt="Your Bips and group chats">
  <img src="site/src/bipagents/demo/book_table-en.jpg" width="31%" alt="Choosing a restaurant and a time">
  <img src="site/src/bipagents/demo/sleep_week-en.jpg" width="31%" alt="A week of sleep in one chart">
</p>

- Talk hands-free on a **Live call**. Each Bip has its own voice.
- Read and edit what your Bips remember in your **Notebook**.
- Sort your mail and add appointments to your calendar.
- Watch a Bip browse the web and take over at any time.
- Get a page with an interactive map for your trip.
- Listen to two Bips host a podcast about a topic you choose.
- Schedule routines and get notified when long tasks finish.
- Share a family Bip while keeping your own space private.

## How it runs

**BipAgents 1.3 runs your agents on its own Rust engine.** It calls your chosen model and checks permissions.

### Starting fresh

The installer sets up BipAgents without Hermes. Your conversations, memory and files live on the machine running your Bips.

```mermaid
flowchart TB
    App["Mobile app"] <--> Engine["BipAgents · Rust"]
    Engine <--> Data["Memory and chats"]
    Engine <--> Model["AI model"]
```

### Already using Hermes Agent?

Run the installer there and choose your agents, including your main one if you like. Both engines share their memory and chats. Start a conversation in Hermes and pick it up on your phone.

```mermaid
flowchart TB
    App["Mobile app"] <--> Rust["BipAgents · Rust"]
    CLI["Terminal"] <--> Hermes["Hermes Agent"]
    Rust <--> Profiles["Selected profiles<br/>Memory and chats"]
    Hermes <--> Profiles
```

Your Hermes keeps running with its own settings, keys and external tools. BipAgents doesn't copy its routines.
If you connected **BipAgents 1.2** to your own Hermes, updating keeps that setup until you choose [`bipagents switch-rust --keep-hermes`](installer/README.md#if-you-already-have-hermes).

## Privacy and security

- **Bips ask for your OK** before critical actions like paying or deleting mail.
- The vault fills in passwords and card numbers without showing them to your Bips.
- The model sees the messages it answers and their context, never vault secrets.
- With isolation enabled, each Bip has its own sandbox.

The vault and live browser require all profiles to be isolated. Alongside Hermes, BipAgents blocks commands and code without a sandbox. Hermes keeps its own rules.

<p align="center"><picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/security/who-sees-what.en.dark.svg">
    <img src="docs/security/who-sees-what.en.light.svg" width="480" alt="Who sees what? The model sees messages, sites see visits and the relay carries sealed notifications. The key service holds one key share for each protected place.">
</picture></p>

Agents can make mistakes, and a server operator could access data on the machine. [Security model](docs/security-model.md) · [App data](docs/app-data.md) · [Report a vulnerability](SECURITY.md)

## Get started

**On your computer** · Free to self-host. You cover any model or hosting costs. Install [Tailscale](https://tailscale.com/download) on your phone and a computer that stays on. On Mac or Linux, run

```bash
curl -fsSL https://raw.githubusercontent.com/BipAgents/BipAgents/stable/install.sh | bash
```

On **Windows 11**, open PowerShell as administrator to install through WSL2.

```powershell
irm https://raw.githubusercontent.com/BipAgents/BipAgents/stable/install.ps1 | iex
```

Choose your model, then scan the QR code in the [app](https://bipagents.com/beta/). [Self-hosting guide](docs/self-hosting.md) · [Updates and backups](installer/README.md)

**Hosted by Kerfy Studio** · [Request a free beta code](https://bipagents.com/code/) for a private space in the EU.
Places are limited. Paid plans open after the beta.

- **Weekly AI credit** is shared across the plan. **Solo** includes €1.20, **Plus** €3.60, **Duo** €2.40 and **Famille** €4.80
  (up to 6 people). The app estimates how many messages that covers. Browser tasks use more than simple messages.
- Credit renews on Mondays at 4 am in the time zone set for the paying member's space.
  Unused weekly credit expires then. You keep any credit you bought until you use it.

## Explore the project

[Engine](bridge-rs/src/agent_runtime/) · [BipAgents server](bridge/README.md) · [Features](docs/what-the-bridge-adds.md) · [Contribute](CONTRIBUTING.md) · [MIT license](LICENSE) · [Trademarks](TRADEMARKS.md)

[Kerfy Studio](https://kerfystudio.com/en/) publishes BipAgents. The full apps and subscription service are private.
Thanks to Nous Research for [Hermes Agent](https://github.com/NousResearch/hermes-agent), the open-source project whose profile format we support. We maintain [patches](hermes/patches/README.md) for older installations that run Hermes.
The Bips' voices use [Kyutai](https://kyutai.org)'s Pocket TTS.

Check our promises in the published account encryption code ([iOS](App/Features/Account/AccountCrypto.swift) · [Android](android/app/src/main/java/io/github/bipagents/account/AccountCrypto.kt)) and the [demo scenarios](App/Resources/Demo/demo.json).

[Play with the Bips](https://bipagents.com/play/) · [@Bob_AI_Digger](https://x.com/Bob_AI_Digger) · <support@bipagents.com> · <security@bipagents.com>
