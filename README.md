<p align="center">English · <a href="README.fr.md">Français</a></p>

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/github/bipagents-en-dark.png">
    <img src="docs/github/bipagents-en-light.png" width="100%" alt="BipAgents — A table for two?">
  </picture>
</p>

<p align="center">
  <strong>Personal AI agents for iPhone, iPad and Android.</strong><br>
  Run them on your computer or in a private space in Europe.
</p>

<p align="center">
  <a href="https://bipagents.com/demo/">Watch the demo</a> ·
  <a href="#get-started">Get started</a> ·
  <a href="https://bipagents.com/">bipagents.com</a>
</p>

## What can a Bip do for you?

“Find a table for two on Friday.” Your Bip checks the times, shows you the options and asks before booking.
Pick a time and it can add dinner to your calendar.

<p align="center">
  <img src="site/src/bipagents/shots/home-en.jpg" width="31%" alt="Your Bips and group chats">
  <img src="site/src/bipagents/demo/book_table-en.jpg" width="31%" alt="Choosing a restaurant and a time">
  <img src="site/src/bipagents/demo/sleep_week-en.jpg" width="31%" alt="A week of sleep in one chart">
</p>

Give each Bip a job and a voice. Ask one to sort your mail, another to review your sleep each week.
Text them or call hands-free. You can read and edit what they keep in your Notebook.

## How it runs

**BipAgents 1.3 runs your agents on its own Rust engine.** It connects the apps to your agents, calls the AI model
you choose and checks what each agent is allowed to do.

### Starting fresh

The installer sets up BipAgents without Hermes. Your conversations, memory and files live on the machine running your Bips.

```mermaid
flowchart TB
    App["Mobile app"] <--> Engine["BipAgents · Rust"]
    Engine <--> Data["Memory and chats"]
    Engine <--> Model["AI model"]
```

### Already using Hermes Agent?

Run the same installer on that machine. Pick the agents you want in the app, including your main agent if you like.
You can start a chat in Hermes and continue it on your phone. Both engines use the same memory and conversations.

```mermaid
flowchart TB
    App["Mobile app"] <--> Rust["BipAgents · Rust"]
    CLI["Terminal"] <--> Hermes["Hermes Agent"]
    Rust <--> Profiles["Selected profiles<br/>Memory and chats"]
    Hermes <--> Profiles
```

Your Hermes keeps running with its own settings, keys and external tools. BipAgents doesn't copy its routines.
If you connected **BipAgents 1.2** to your own Hermes, updating keeps that setup until you choose
[`bipagents switch-rust --keep-hermes`](installer/README.md#if-you-already-have-hermes).

## Get started

**On your computer** · Free to self-host. You cover any model or hosting costs. Install
[Tailscale](https://tailscale.com/download) on your phone and a computer that stays on. On Mac or Linux, run

```bash
curl -fsSL https://raw.githubusercontent.com/BipAgents/BipAgents/stable/install.sh | bash
```

On **Windows 11**, open PowerShell as administrator to install through WSL2.

```powershell
irm https://raw.githubusercontent.com/BipAgents/BipAgents/stable/install.ps1 | iex
```

Choose your model, then scan the QR code in the [app](https://bipagents.com/beta/).
[Self-hosting guide](docs/self-hosting.md) · [Updates and backups](installer/README.md)

**Hosted by Kerfy Studio** · [Request a free beta code](https://bipagents.com/code/) for a private space in the EU.
Places are limited. Paid plans open after the beta.

- **Weekly AI credit** is shared across the plan. **Solo** includes €1.20, **Duo** €2.40 and **Famille** €7.20
  (up to 6 people). The app estimates how many messages that covers. Browser tasks use more than simple messages.
- Credit renews on Mondays at 4 am in the time zone set for the paying member's space.
  Unused weekly credit expires then. You keep any credit you bought until you use it.

## What you control

Bips ask for approval before paying or sending mail in your name. The vault can fill passwords without showing them
to the model. The vault and live browser require isolated agents.

The model receives the messages and context it needs to reply. Agents can make mistakes, and a server operator
could access data on the machine. [Security model](docs/security-model.md) · [App data](docs/app-data.md) ·
[Report a vulnerability](SECURITY.md)

## Explore the project

[Engine](bridge-rs/src/agent_runtime/) · [Bridge](bridge/README.md) · [Features](docs/what-the-bridge-adds.md) ·
[Contribute](CONTRIBUTING.md) · [MIT license](LICENSE) · [Trademarks](TRADEMARKS.md)

[Kerfy Studio](https://kerfystudio.com/en/) publishes BipAgents. The mobile apps and hosted subscription service are private.
Thanks to Nous Research for [Hermes Agent](https://github.com/NousResearch/hermes-agent), the open-source project
whose profile format we support. We maintain [patches](hermes/patches/README.md) for older installations that run Hermes.
The Bips' voices use [Kyutai](https://kyutai.org)'s Pocket TTS.
