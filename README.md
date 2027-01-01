<p align="center"><picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/github/bipagents-en-dark.png">
  <img src="docs/github/bipagents-en-light.png" width="420" alt="BipAgents — A table for two?">
</picture></p>

<p align="center"><strong>Personal AI assistants for iPhone, iPad and Android.</strong><br>
Dinner on Friday? Ask a Bip to find available tables and book the one you choose.<br>
Run your Bips on your computer or in a private space in the EU.</p>

<p align="center"><a href="#get-started">Get started</a> · <a href="https://bipagents.com/demo/">Watch the demo</a> · <a href="README.fr.md">Français</a></p>

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/github/table-en-dark.webp">
    <img src="docs/github/table-en-light.webp" width="260" alt="Daily offers three restaurants for Friday, with times and ratings.">
  </picture>
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/github/home-en-dark.webp">
    <img src="docs/github/home-en-light.webp" width="260" alt="Your Bips, their latest messages and a Cooking assistant shared with you.">
  </picture>
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/github/sleep-en-dark.webp">
    <img src="docs/github/sleep-en-light.webp" width="260" alt="Coach charts seven nights of sleep and suggests a change to your evening routine.">
  </picture>
</p>

Tell one Bip to check your email and calendar every morning. Share another with your family to plan meals. You choose which apps each Bip can use. Talk hands-free or send a message.

## Get started

[Join the free beta](https://bipagents.com/beta/) to get the app and try the built-in demo.

**Hosted by Kerfy Studio.** Places are limited. The [beta](docs/legal/beta.en.md) ends on January 5, 2027. Beta users keep their space free through February 5 without an automatic subscription.

**On your own computer.** Install [Tailscale](https://tailscale.com/download) on your phone and computer. Keep the computer awake and online. On Mac or Linux, run this in a terminal.

```bash
curl -fsSL https://raw.githubusercontent.com/BipAgents/BipAgents/stable/install.sh | bash
```

On Windows 11, open PowerShell as administrator to install through WSL2.

```powershell
irm https://raw.githubusercontent.com/BipAgents/BipAgents/stable/install.ps1 | iex
```

Choose a model, then scan the QR code in the app. [Setup guide](docs/self-hosting.md) · [Updates and backups](installer/README.md)

## Privacy

Your chats and files live on the computer running your Bips. Whoever manages it could access them. The AI model receives your messages and the context it needs to answer.

BipAgents asks before paying or deleting an email. A Bip can make mistakes, so check the details before you agree. [How permissions work](docs/security-model.md) · [App data](docs/app-data.md) · [Report a vulnerability](SECURITY.md)

## Pricing

**Self-hosting is free.** You pay for any model or hosting services you use.

**Hosted plans after the beta.** Everyone gets a private space. On Duo (2 people) and Family (up to 6), you share the plan’s AI credit.

Prices include French VAT. The table shows monthly prices and weekly AI credit.

| Plan | Web | App | AI credit |
| --- | ---: | ---: | ---: |
| Solo | €11.99 | €12.99 | €1.20 |
| Plus | €22.99 | €24.99 | €3.60 |
| Duo | €17.99 | €19.99 | €2.40 |
| Family | €26.99 | €29.99 | €4.80 |

Unused weekly credit expires on Monday. Purchased top-ups carry over. [Annual prices and terms](docs/legal/offer.en.md)

## How it works

The [BipAgents Rust engine](docs/what-the-bridge-adds.md) calls the model and checks permissions without requiring Hermes. With [Hermes Agent](https://github.com/NousResearch/hermes-agent) by Nous Research, you can [share memory and chats for selected profiles](installer/README.md#if-you-already-have-hermes) while keeping your Hermes settings, keys, tools and routines in place.

[Kerfy Studio](https://kerfystudio.com/en/) publishes BipAgents. The full apps and subscription service are private. The Bips’ voices use [Pocket TTS](https://kyutai.org/) by Kyutai.

[Engine source](bridge-rs/src/agent_runtime/) · [Demo scripts](App/Resources/Demo/demo.json) · [Contribute](CONTRIBUTING.md) · [MIT license](LICENSE) · [Trademarks](TRADEMARKS.md)
