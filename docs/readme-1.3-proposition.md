# Proposition de présentation GitHub pour BipAgents 1.3 (FR + EN)

> **Statut : PROPOSITION POUR RELECTURE — rien n'est publié.**
> Fichier de travail destiné à la relecture par Claude et à la validation d'Alex avant toute modification de `README.md`, `README.fr.md` ou de la description du dépôt GitHub.

---

## 1. Description courte du dépôt GitHub (« About »)

- **Anglais (recommandé pour le dépôt GitHub) :**
  > AI agents that act for you, like pocket-sized buddies — iPhone, iPad and Android apps with a standalone Rust engine, compatible with Hermes Agent.
- **Français :**
  > Des agents IA qui agissent pour vous, comme des compagnons de poche — apps iPhone, iPad et Android avec un moteur Rust autonome, compatible avec Hermes Agent.

---

## 2. Version française (pour `README.fr.md`)

### Sous-titre d'en-tête

> **Des agents IA qui agissent pour vous, comme des compagnons de poche.**
> Apps pour iPhone, iPad et Android, propulsées par un moteur Rust autonome et léger — **compatible avec [Hermes Agent](https://github.com/NousResearch/hermes-agent)** (open source, Nous Research).

### Section « Comment ça tourne : deux façons d'installer BipAgents »

À partir de la version 1.3, **BipAgents n'a plus besoin d'Hermes Agent pour fonctionner** : un programme autonome en Rust gère vos agents, leur mémoire, leur sécurité et la liaison avec vos apps. Au repos, le moteur Rust seul consomme environ 70 à 80 Mo de mémoire (contre environ 580 Mo pour le moteur Hermes en 1.2), auxquels s'ajoutent environ 90 à 130 Mo pour le service local de recherche web (SearXNG) — soit environ 200 Mo au total.

Et si vous utilisez déjà **[Hermes Agent](https://github.com/NousResearch/hermes-agent)** (open source, par Nous Research), BipAgents 1.3 s’installe directement à ses côtés et conserve ses réglages.

#### Cas 1 — Installation neuve (sans Hermes)

Idéal si vous partez de zéro : le moteur Rust sur votre Mac, PC Linux ou petit serveur, accompagné de son service de recherche web locale et des voix à la demande. Pas d'Hermes Python à installer ni à maintenir.

```mermaid
flowchart LR
    Apps["Apps BipAgents<br/>(iPhone · iPad · Android)"]
    Rust["Moteur BipAgents (Rust)<br/>Agents · Liaison · Sécurité"]
    Data["Vos données locales<br/>Mémoire · Conversations · Coffre · Carnet"]
    LLM["Modèle d'IA<br/>(EUrouter, local, API...)"]

    Apps <-->|"Chiffré (Tailscale ou offre)"| Rust
    Rust <--> Data
    Rust <--> LLM
```

- **Léger et sans Hermes Python** : le moteur d'agents et la liaison tournent dans un seul binaire Rust, complété par la recherche web locale (SearXNG) et les voix chargées uniquement quand un agent parle.
- **Tout reste chez vous** : mémoire, conversations, fichiers et coffre chiffré (quand vos agents tournent en bac à sable) restent sur votre machine ou dans votre espace privé sur l'offre.
- **Même sécurité** : chaque agent travaille dans son bac à sable quand Podman ou Docker et l’image du bac à sable sont disponibles, et vous validez sur votre téléphone avant de payer, d'écrire en votre nom, de publier, de supprimer ou de donner vos coordonnées à un nouveau site.

#### Cas 2 — À côté d'un Hermes Agent déjà installé

Vous utilisez déjà [Hermes Agent](https://github.com/NousResearch/hermes-agent) (dans votre terminal, sur Telegram, Discord…) et vous voulez ajouter les apps BipAgents sans rien casser ? Dès l'installation 1.3, les deux moteurs tournent côte à côte et se partagent simplement le même dossier de profils.

```mermaid
flowchart TB
    subgraph Vous["Vos interfaces"]
        Apps["Apps BipAgents<br/>(iPhone · iPad · Android)"]
        Other["Terminal · Telegram · Discord"]
    end

    subgraph Moteurs["Deux moteurs indépendants"]
        Rust["Moteur BipAgents (Rust)<br/>Outils BipAgents + règle des cartes"]
        Hermes["Votre Hermes Agent<br/>Reste allumé et intact<br/>Garde ses propres outils"]
    end

    Shared[("Dossier de profils partagé<br/>Mêmes agents · Même mémoire · Mêmes conversations")]

    Apps <--> Rust
    Other <--> Hermes
    Rust <-->|"Partage sûr"| Shared
    Hermes <--> Shared
```

- **Vos agents choisis sont réunis** : les agents Hermes existants que vous sélectionnez à l'installation (y compris votre agent principal) apparaissent directement dans BipAgents. Les profils créés plus tard dans Hermes ne sont pas ajoutés automatiquement.
- **Même mémoire et mêmes conversations** : une conversation commencée dans votre Hermes continue naturellement sur votre téléphone dans BipAgents, et inversement. Les souvenirs ajoutés des deux côtés en même temps sont fusionnés sans rien perdre.
- **Votre Hermes reste en marche.** BipAgents ne le redémarre pas et ne le met pas à jour. Une installation neuve préserve sa configuration et ses clés. Les deux programmes enregistrent les conversations et les souvenirs dans les profils partagés, où peuvent aussi apparaître des fichiers temporaires de coordination. Si vous venez de BipAgents 1.2, la bascule restaure les réglages antérieurs à BipAgents sur disque. La passerelle de votre Hermes les relira à son prochain redémarrage.
- **Vos agents conservent leurs outils autorisés.** Ils peuvent créer des fichiers dans leur dossier de travail BipAgents et vous les envoyer dans la conversation. Les outils externes de votre Hermes lui restent réservés. Le coffre et le navigateur visible exigent que tous les profils soient en bac à sable. Les souvenirs ajoutés ou modifiés par votre Hermes après la bascule sont traités comme des informations venant de l’extérieur.
- **Où les commandes s’exécutent.** Sur Linux, un profil local utilise un bac à sable si Podman ou Docker dispose de l’image configurée (`localhost/bipagents-sandbox:latest` par défaut). Avec Podman, BipAgents récupère l’image par défaut si elle manque et la vérifie dans votre compte lors de l’installation, de la bascule et des mises à jour du moteur Rust. Si vous utilisez Docker ou une image personnalisée, vous fournissez l’image. Sans elle ou sans moteur de conteneur, le terminal et le code d’un profil local s’exécutent directement sur votre compte. Sur Mac, les profils locaux utilisent le bac à sable du système. Un profil configuré pour exiger un conteneur conserve cette exigence.
- **Choix explicite lors d'une mise à jour depuis 1.2** : si vous aviez déjà branché BipAgents 1.2 sur votre Hermes, la mise à jour 1.3 ne bascule rien toute seule. Quand vous êtes prêt :
  ```bash
  bipagents switch-rust --keep-hermes
  ```

### Section « Ce que BipAgents apporte » (remplace « Ce que BipAgents ajoute à Hermes Agent »)

- **Conçu pour le téléphone** : des apps claires au lieu d'un terminal, une voix pour chaque agent, des appels **Live** mains libres, des notifications dont le texte ne passe jamais par Apple ni Google, des validations depuis l'écran verrouillé.
- **Plusieurs agents par personne**, chacun avec sa mémoire et sa voix — plus un bac à sable (quand Podman ou Docker et l’image du bac à sable sont disponibles) et un vrai navigateur visible en direct où vous pouvez reprendre la main (sur une installation neuve Linux avec Podman/Docker, ou en Cas 2 lorsque tous vos profils Hermes sont déjà en bac à sable).
- **Demande avant d'agir** : des cartes en français simple avant de payer, d'écrire en votre nom, de publier, de supprimer ou de donner vos coordonnées à un nouveau site ; un coffre dont les agents ne voient jamais les secrets (disponible dès que les agents tournent en bac à sable, désactivé en Cas 2 si un profil tourne hors bac à sable).
- **Format ouvert partagé avec [Hermes Agent](https://github.com/NousResearch/hermes-agent)** : même format de profils, de mémoire et d'historique de conversations, pour utiliser BipAgents seul ou côte à côte avec votre Hermes.
- **Sobre en ressources** : moteur d'agents et liaison dans un programme Rust autonome, service local de recherche web dédié (SearXNG), et voix chargées à la demande puis déchargées après inactivité.

---

## 3. English version (for `README.md`)

### Header subtitle

> **AI agents that act for you, like pocket-sized buddies.**
> Apps for iPhone, iPad and Android, powered by a lightweight standalone Rust engine — **compatible with [Hermes Agent](https://github.com/NousResearch/hermes-agent)** (open source, by Nous Research).

### Section "How it runs: two ways to install BipAgents"

Starting with version 1.3, **BipAgents no longer requires Hermes Agent to run**: a standalone Rust program handles your agents, their memory, their safety rules, and the connection to your phone apps. At rest, the Rust engine itself uses roughly 70–80 MB of memory (down from ~580 MB for the 1.2 Hermes stack), plus ~90–130 MB for the local web search service (SearXNG) — about 200 MB total.

And if you already run **[Hermes Agent](https://github.com/NousResearch/hermes-agent)** (open source, by Nous Research), a fresh 1.3 install runs directly side by side with it and keeps your Hermes settings.

#### Setup 1 — Fresh install (without Hermes)

Best if you are starting fresh: the Rust engine on your Mac, Linux computer or small server, paired with its local web search service and on-demand voices. No separate Hermes Python runtime to install or maintain.

```mermaid
flowchart LR
    Apps["BipAgents Apps<br/>(iPhone · iPad · Android)"]
    Rust["BipAgents Engine (Rust)<br/>Agents · App Link · Safety"]
    Data["Your Local Data<br/>Memory · Conversations · Vault · Notebook"]
    LLM["AI Model<br/>(EUrouter, local, API...)"]

    Apps <-->|"Encrypted (Tailscale or hosted)"| Rust
    Rust <--> Data
    Rust <--> LLM
```

- **Lightweight, no Hermes Python daemon**: the agent engine and app bridge run in one Rust binary, paired with local web search (SearXNG) and on-demand voices loaded only while speaking.
- **Everything stays yours**: memory, conversations, files and encrypted vault (when agents run in a sandbox) live on your machine or in your private space on the hosted offer.
- **Safety built in**: each agent runs in its own sandbox when Podman or Docker and the sandbox image are available, and asks for your OK on your phone before paying, writing in your name, publishing, deleting, or sharing your contact details with a new website.

#### Setup 2 — Side by side with an existing Hermes Agent

Already using [Hermes Agent](https://github.com/NousResearch/hermes-agent) (from your terminal, Telegram, Discord…) and want the BipAgents mobile apps without changing your setup? From version 1.3, fresh installs run side by side out of the box and simply share the same profile folder.

```mermaid
flowchart TB
    subgraph You["Your interfaces"]
        Apps["BipAgents Apps<br/>(iPhone · iPad · Android)"]
        Other["Terminal · Telegram · Discord"]
    end

    subgraph Engines["Two independent engines"]
        Rust["BipAgents Engine (Rust)<br/>BipAgents tools + approval cards"]
        Hermes["Your Hermes Agent<br/>Stays running and intact<br/>Keeps its own external tools"]
    end

    Shared[("Shared profile folder<br/>Same agents · Same memory · Same conversations")]

    Apps <--> Rust
    Other <--> Hermes
    Rust <-->|"Safe sharing"| Shared
    Hermes <--> Shared
```

- **Your chosen agents brought together**: the existing Hermes agents you select during install (including your main profile) appear directly in BipAgents. Profiles created later in Hermes are not added automatically.
- **Same memory and conversations**: start a conversation in Hermes and continue it on your phone in BipAgents — or the other way around. Memory notes added on both sides at the same time are merged without losing anything.
- **Your Hermes keeps running.** BipAgents never restarts it or updates it. A fresh install keeps your settings and keys intact. Both programs save conversations and memories in the shared profiles, where they can also create coordination files. Switching from BipAgents 1.2 restores your earlier settings on disk. Your Hermes gateway will read them the next time it starts.
- **Agents keep their permitted tools.** They can create files in their BipAgents workspace and send them to you in the conversation. Your external Hermes tools stay in Hermes. The vault and visible browser require all profiles to be sandboxed. BipAgents treats memories added or edited by Hermes after the switch as outside information.
- **Where commands run.** On Linux a local profile uses a sandbox when Podman or Docker has the configured image (`localhost/bipagents-sandbox:latest` by default). With Podman, BipAgents fetches the default image if missing and checks it in your account when you install, switch to Rust or update a Rust installation. With Docker or a custom image, you supply the image. Without the image or a container engine, a local profile runs terminal commands and code directly under your account. On Mac, local profiles use the system sandbox. A profile configured to require a container still requires one.
- **Opt-in when upgrading from 1.2**: if you previously connected BipAgents 1.2 to your own Hermes, updating to 1.3 never forces a switch. Whenever you are ready:
  ```bash
  bipagents switch-rust --keep-hermes
  ```

### Section "What BipAgents brings" (replaces "What BipAgents adds to Hermes Agent")

- **Made for the phone**: clean mobile apps instead of a terminal, a voice for each agent, hands-free **Live** calls, notifications whose text never passes through Apple or Google, approvals answered from the lock screen.
- **Several agents per person**, each with its own memory and voice — plus a sandbox (when Podman or Docker and the sandbox image are available) and a live browser you can watch and take over (on fresh Linux installs with Podman/Docker, or in Setup 2 when all your Hermes profiles are already sandboxed).
- **Asks before it acts**: plain-language approval cards before paying, writing in your name, publishing, deleting, or sharing your contact details with a new website; a vault whose secrets agents never see (available whenever agents run in a sandbox; disabled in Setup 2 if an existing profile runs unsandboxed).
- **Open format shared with [Hermes Agent](https://github.com/NousResearch/hermes-agent)**: uses the same profile, memory and conversation history format, so you can run BipAgents standalone or side by side with your Hermes.
- **Resource-conscious**: standalone Rust program for the agent engine and app bridge, companion local web search service (SearXNG), and on-demand voices that unload automatically when idle.
