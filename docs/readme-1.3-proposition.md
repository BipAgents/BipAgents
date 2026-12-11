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

À partir de la version 1.3, **BipAgents n'a plus besoin d'Hermes Agent pour fonctionner** : un seul programme en Rust gère à la fois vos agents, leur mémoire, leur sécurité et la liaison avec vos apps. Il est beaucoup plus léger (environ 10 fois moins de mémoire au repos) et démarre instantanément.

Et si vous utilisez déjà **[Hermes Agent](https://github.com/NousResearch/hermes-agent)** (open source, par Nous Research), BipAgents reste **pleinement compatible avec Hermes Agent** : les deux tournent côte à côte sans jamais se gêner.

#### Cas 1 — Installation neuve (sans Hermes)

Idéal si vous partez de zéro : un seul programme Rust sur votre Mac, PC Linux ou petit serveur. Pas de Python d'Hermes à installer ni à maintenir.

```mermaid
flowchart LR
    Apps["Apps BipAgents<br/>(iPhone · iPad · Android)"]
    Rust["Moteur BipAgents (Rust)<br/>Pont + Agents + Sécurité"]
    Data["Vos données locales<br/>Mémoire · Conversations · Coffre · Carnet"]
    LLM["Modèle d'IA<br/>(EUrouter, local, API...)"]

    Apps <-->|"Chiffré (Tailscale ou offre)"| Rust
    Rust <--> Data
    Rust <--> LLM
```

- **Un seul programme léger** en Rust : moins de mémoire, des réponses plus rapides, zéro dépendance Python d'agent.
- **Tout reste chez vous** : mémoire, conversations, fichiers et coffre chiffré sur votre machine (ou dans votre espace privé sur l'offre).
- **Même sécurité** : chaque agent travaille dans son bac à sable, et vous validez sur votre téléphone avant tout paiement, envoi ou remplissage de mot de passe.

#### Cas 2 — À côté d'un Hermes Agent déjà installé

Vous utilisez déjà [Hermes Agent](https://github.com/NousResearch/hermes-agent) (dans votre terminal, sur Telegram, Discord…) et vous voulez ajouter les apps BipAgents sans rien casser ? Les deux moteurs se partagent simplement le même dossier `~/.hermes`.

```mermaid
flowchart TB
    subgraph Vous["Vos interfaces"]
        Apps["Apps BipAgents<br/>(iPhone · iPad · Android)"]
        Other["Terminal · Telegram · Discord"]
    end

    subgraph Moteurs["Deux moteurs indépendants"]
        Rust["Moteur BipAgents (Rust)<br/>Outils BipAgents + règle des cartes"]
        Hermes["Votre Hermes Agent<br/>Jamais arrêté ni modifié<br/>Garde ses outils externes et plugins"]
    end

    Shared[("Dossier commun ~/.hermes<br/>Mêmes agents · Même mémoire · Mêmes conversations")]

    Apps <--> Rust
    Other <--> Hermes
    Rust <-->|"Lecture / écriture protégée"| Shared
    Hermes <--> Shared
```

- **Les agents sont réunis** : vos agents Hermes apparaissent dans BipAgents, et un agent créé dans BipAgents est visible dans Hermes.
- **Même mémoire et mêmes conversations** : une conversation commencée dans votre Hermes continue naturellement sur votre téléphone dans BipAgents, et inversement. Les souvenirs ajoutés des deux côtés en même temps sont fusionnés sans rien perdre.
- **Votre Hermes n'est jamais arrêté ni modifié** : sa configuration, son modèle, ses canaux (Telegram, Discord…) et ses mises à jour restent intacts.
- **Chacun garde ses outils et ses règles** : vos outils externes et plugins Hermes restent strictement côté Hermes ; côté BipAgents, nos garde-fous restent actifs (notamment la prudence renforcée sur tout ce qui vient de l'extérieur).
- **Choix explicite lors d'une mise à jour** : si vous aviez déjà branché BipAgents sur votre Hermes, la mise à jour 1.3 ne bascule rien toute seule. Quand vous êtes prêt :
  ```bash
  bipagents switch-rust --keep-hermes
  ```

### Section « Ce que BipAgents apporte » (remplace « Ce que BipAgents ajoute à Hermes Agent »)

- **Conçu pour le téléphone** : des apps claires au lieu d'un terminal, une voix pour chaque agent, des appels **Live** mains libres, des notifications dont le texte ne passe jamais par Apple ni Google, des validations depuis l'écran verrouillé.
- **Plusieurs agents par personne**, chacun avec son bac à sable, son vrai navigateur visible en direct (où vous pouvez reprendre la main), sa mémoire et sa voix.
- **Demande avant d'agir** : des cartes en français simple avant tout paiement, envoi en votre nom, suppression définitive ou remplissage de mot de passe ; un coffre dont les agents ne voient jamais les secrets.
- **Compatible avec [Hermes Agent](https://github.com/NousResearch/hermes-agent)** : même format de profils, de mémoire (`MEMORY.md`, `USER.md`) et d'historique (`state.db`), pour utiliser BipAgents seul ou côte à côte avec votre Hermes.
- **Léger et sobre** : un seul programme Rust autonome, voix chargées uniquement au besoin, recherche locale intégrée, mise en veille au repos.

---

## 3. English version (for `README.md`)

### Header subtitle

> **AI agents that act for you, like pocket-sized buddies.**
> Apps for iPhone, iPad and Android, powered by a lightweight standalone Rust engine — **compatible with [Hermes Agent](https://github.com/NousResearch/hermes-agent)** (open source, by Nous Research).

### Section "How it runs: two ways to install BipAgents"

Starting with version 1.3, **BipAgents no longer requires Hermes Agent to run**: a single standalone Rust program handles your agents, their memory, their security rules, and the connection to your phone apps. It uses roughly 10x less memory at rest and starts right away.

And if you already run **[Hermes Agent](https://github.com/NousResearch/hermes-agent)** (open source, by Nous Research), BipAgents stays **fully compatible with Hermes Agent**: both run side by side without stepping on each other.

#### Setup 1 — Fresh install (without Hermes)

Best if you are starting fresh: one lightweight Rust binary on your Mac, Linux computer or small server. No separate Hermes Python runtime to install or maintain.

```mermaid
flowchart LR
    Apps["BipAgents Apps<br/>(iPhone · iPad · Android)"]
    Rust["BipAgents Engine (Rust)<br/>Bridge + Agents + Safety"]
    Data["Your Local Data<br/>Memory · Conversations · Vault · Notebook"]
    LLM["AI Model<br/>(EUrouter, local, API...)"]

    Apps <-->|"Encrypted (Tailscale or hosted)"| Rust
    Rust <--> Data
    Rust <--> LLM
```

- **One small Rust program**: much lower memory use, faster replies, no extra Python agent daemon.
- **Everything stays yours**: memory, conversations, files and encrypted vault live on your machine (or in your private space on the hosted offer).
- **Safety built in**: each agent runs in its own sandbox, and asks for your OK on your phone before paying, sending on your behalf, or filling a password.

#### Setup 2 — Side by side with an existing Hermes Agent

Already using [Hermes Agent](https://github.com/NousResearch/hermes-agent) (from your terminal, Telegram, Discord…) and want the BipAgents mobile apps without changing your setup? Both engines simply share the same `~/.hermes` folder.

```mermaid
flowchart TB
    subgraph You["Your interfaces"]
        Apps["BipAgents Apps<br/>(iPhone · iPad · Android)"]
        Other["Terminal · Telegram · Discord"]
    end

    subgraph Engines["Two independent engines"]
        Rust["BipAgents Engine (Rust)<br/>BipAgents tools + approval cards"]
        Hermes["Your Hermes Agent<br/>Never stopped or modified<br/>Keeps its external tools & plugins"]
    end

    Shared[("Shared ~/.hermes folder<br/>Same agents · Same memory · Same conversations")]

    Apps <--> Rust
    Other <--> Hermes
    Rust <-->|"Safe shared read / write"| Shared
    Hermes <--> Shared
```

- **Agents brought together**: your Hermes agents show up in BipAgents, and any agent you create in BipAgents is ready in Hermes too.
- **Same memory and conversations**: start a conversation in Hermes and continue it on your phone in BipAgents — or the other way around. Memory notes added on both sides at the same time are merged without losing anything.
- **Your Hermes is never stopped or modified**: your config, model, channels (Telegram, Discord…) and self-updates stay untouched.
- **Clear boundary for tools and safety**: external MCP tools and plugins configured in your Hermes stay strictly on the Hermes side; BipAgents keeps its own safety rules active (including extra caution whenever content came from outside).
- **Opt-in on update**: if you previously connected BipAgents to your own Hermes, updating to 1.3 never forces a switch. Whenever you are ready:
  ```bash
  bipagents switch-rust --keep-hermes
  ```

### Section "What BipAgents brings" (replaces "What BipAgents adds to Hermes Agent")

- **Made for the phone**: clean mobile apps instead of a terminal, a voice for each agent, hands-free **Live** calls, notifications whose text never passes through Apple or Google, approvals answered from the lock screen.
- **Several agents per person**, each with its own sandbox, its own live browser you can watch and take over, its own memory and voice.
- **Asks before it acts**: plain-language approval cards before any payment, message sent in your name, permanent deletion or password fill; a vault whose secrets agents never see.
- **Compatible with [Hermes Agent](https://github.com/NousResearch/hermes-agent)**: shares the exact profile, memory (`MEMORY.md`, `USER.md`) and conversation (`state.db`) format, so you can run BipAgents standalone or side by side with your Hermes.
- **Light and fast**: single standalone Rust binary, on-demand voices, built-in local web search, low idle footprint.
