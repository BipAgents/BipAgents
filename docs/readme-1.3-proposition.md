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

À partir de la version 1.3, **BipAgents n'a plus besoin d'Hermes Agent pour fonctionner** : un seul programme en Rust gère à la fois vos agents, leur mémoire, leur sécurité et la liaison avec vos apps. Il utilise environ 8 fois moins de mémoire au repos (mesuré : 580 Mo → 70 Mo).

Et si vous utilisez déjà **[Hermes Agent](https://github.com/NousResearch/hermes-agent)** (open source, par Nous Research), les deux tournent côte à côte sans se gêner.

#### Cas 1 — Installation neuve (sans Hermes)

Idéal si vous partez de zéro : un seul programme Rust sur votre Mac, PC Linux ou petit serveur. Pas d'Hermes Python à installer ni à maintenir.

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

- **Un seul programme léger** en Rust : environ 8 fois moins de mémoire au repos, zéro dépendance Python d'agent.
- **Tout reste chez vous** : mémoire, conversations, fichiers et coffre chiffré sur votre machine (ou dans votre espace privé sur l'offre).
- **Même sécurité** : chaque agent travaille dans son bac à sable quand Podman ou Docker est présent, et vous validez sur votre téléphone avant de payer, d'écrire en votre nom, de publier, de supprimer ou de donner vos coordonnées à un nouveau site.

#### Cas 2 — À côté d'un Hermes Agent déjà installé

Vous utilisez déjà [Hermes Agent](https://github.com/NousResearch/hermes-agent) (dans votre terminal, sur Telegram, Discord…) et vous voulez ajouter les apps BipAgents sans rien casser ? Les deux moteurs se partagent simplement le même dossier de profils.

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

- **Vos agents sont réunis** : vos agents Hermes existants (y compris votre agent principal) apparaissent directement dans BipAgents.
- **Même mémoire et mêmes conversations** : une conversation commencée dans votre Hermes continue naturellement sur votre téléphone dans BipAgents, et inversement. Les souvenirs ajoutés des deux côtés en même temps sont fusionnés sans rien perdre.
- **Votre Hermes n'est pas arrêté** : lors d'une mise à jour depuis BipAgents 1.2, ses réglages sont remis comme avant BipAgents puis laissés intacts ; son modèle, ses canaux (Telegram, Discord…) et ses mises à jour restent les vôtres.
- **Chacun garde ses outils et ses règles** : vos outils externes configurés dans Hermes restent strictement côté Hermes ; côté BipAgents, tous les outils BipAgents et nos garde-fous restent actifs (avec la prudence d'une page web pour tout ce qui vient de l'extérieur).
- **Choix explicite lors d'une mise à jour** : si vous aviez déjà branché BipAgents sur votre Hermes, la mise à jour 1.3 ne bascule rien toute seule. Quand vous êtes prêt :
  ```bash
  bipagents switch-rust --keep-hermes
  ```

### Section « Ce que BipAgents apporte » (remplace « Ce que BipAgents ajoute à Hermes Agent »)

- **Conçu pour le téléphone** : des apps claires au lieu d'un terminal, une voix pour chaque agent, des appels **Live** mains libres, des notifications dont le texte ne passe jamais par Apple ni Google, des validations depuis l'écran verrouillé.
- **Plusieurs agents par personne**, chacun avec sa mémoire, sa voix, son bac à sable (quand Podman ou Docker est présent) et son vrai navigateur visible en direct où vous pouvez reprendre la main.
- **Demande avant d'agir** : des cartes en français simple avant de payer, d'écrire en votre nom, de publier, de supprimer ou de donner vos coordonnées à un nouveau site ; un coffre dont les agents ne voient jamais les secrets.
- **Format ouvert partagé avec [Hermes Agent](https://github.com/NousResearch/hermes-agent)** : même format de profils, de mémoire et d'historique de conversations, pour utiliser BipAgents seul ou côte à côte avec votre Hermes.
- **Léger et sobre** : un seul programme Rust autonome, voix chargées uniquement au besoin, recherche web locale intégrée, mise en veille au repos.

---

## 3. English version (for `README.md`)

### Header subtitle

> **AI agents that act for you, like pocket-sized buddies.**
> Apps for iPhone, iPad and Android, powered by a lightweight standalone Rust engine — **compatible with [Hermes Agent](https://github.com/NousResearch/hermes-agent)** (open source, by Nous Research).

### Section "How it runs: two ways to install BipAgents"

Starting with version 1.3, **BipAgents no longer requires Hermes Agent to run**: a single standalone Rust program handles your agents, their memory, their safety rules, and the connection to your phone apps. It uses roughly 8x less memory at rest (measured: 580 MB → 70 MB).

And if you already run **[Hermes Agent](https://github.com/NousResearch/hermes-agent)** (open source, by Nous Research), both run side by side without stepping on each other.

#### Setup 1 — Fresh install (without Hermes)

Best if you are starting fresh: one lightweight Rust program on your Mac, Linux computer or small server. No separate Hermes Python runtime to install or maintain.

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

- **One small Rust program**: roughly 8x less memory at rest, no extra Python agent daemon.
- **Everything stays yours**: memory, conversations, files and encrypted vault live on your machine (or in your private space on the hosted offer).
- **Safety built in**: each agent runs in its own sandbox when Podman or Docker is installed, and asks for your OK on your phone before paying, writing in your name, publishing, deleting, or sharing your contact details with a new website.

#### Setup 2 — Side by side with an existing Hermes Agent

Already using [Hermes Agent](https://github.com/NousResearch/hermes-agent) (from your terminal, Telegram, Discord…) and want the BipAgents mobile apps without changing your setup? Both engines simply share the same profile folder.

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

- **Your agents brought together**: your existing Hermes agents (including your main profile) appear directly in BipAgents.
- **Same memory and conversations**: start a conversation in Hermes and continue it on your phone in BipAgents — or the other way around. Memory notes added on both sides at the same time are merged without losing anything.
- **Your Hermes is never stopped**: when upgrading from BipAgents 1.2, its settings are restored as before BipAgents and left untouched afterwards; your model, channels (Telegram, Discord…) and self-updates remain yours.
- **Clear boundary for tools and safety**: external tools configured in your Hermes stay strictly on the Hermes side; BipAgents keeps all its own tools and safety rules active (treating external content with the same caution as a web page).
- **Opt-in on update**: if you previously connected BipAgents to your own Hermes, updating to 1.3 never forces a switch. Whenever you are ready:
  ```bash
  bipagents switch-rust --keep-hermes
  ```

### Section "What BipAgents brings" (replaces "What BipAgents adds to Hermes Agent")

- **Made for the phone**: clean mobile apps instead of a terminal, a voice for each agent, hands-free **Live** calls, notifications whose text never passes through Apple or Google, approvals answered from the lock screen.
- **Several agents per person**, each with its own memory, voice, sandbox (when Podman or Docker is installed), and live browser you can watch and take over.
- **Asks before it acts**: plain-language approval cards before paying, writing in your name, publishing, deleting, or sharing your contact details with a new website; a vault whose secrets agents never see.
- **Open format shared with [Hermes Agent](https://github.com/NousResearch/hermes-agent)**: uses the same profile, memory and conversation history format, so you can run BipAgents standalone or side by side with your Hermes.
- **Light and sober**: single standalone Rust program, on-demand voices, built-in local web search, low idle footprint.
