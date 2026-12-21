# Plan — Un seul programme Rust (pont + moteur d'agents) à la place de `bipbridge` + Hermes

> Plan historique de décembre. Le moteur Rust est livré en 1.3. Pour une installation actuelle, consulte le [guide](self-hosting.fr.md).

*10 décembre 2026 — base `origin/int-1.2.2b` (`bfaeea307`), Hermes épinglé `v0.23.6` (`a6d60eda2a`) + 27 patchs actifs dans `hermes/patches/`. Licence Hermes Agent : **MIT** (`Copyright (c) 2025 Nous Research`).*

---

## Résumé court pour Alex

En 1.2, une place BipAgents faisait tourner **deux programmes** : le pont Rust (`bipbridge`, seulement **~20 Mo de RAM anonyme**) et le gateway Python d'Hermes (**372 à 522 Mo** au repos, +25 Mo par agent après son premier tour jamais rendus, +43 Mo pour 17 sous-processus `bip-browser-mcp`, +14 à 27 % de CPU au repos pour 87 connexions MCP en boucle locale). C'est Hermes qui remplit la place, déclenche le swap et bloque la porte.

**Bonne nouvelle tirée du code :**
1. **Zéro changement côté apps (iPhone, Android, Mac)** : `bridge-rs/src/app.rs` n'expose aucune route brute vers Hermes. Toutes les apps parlent déjà exclusivement à `/v1/...` du pont.
2. **Sur les 60 outils intégrés d'Hermes, on n'en garde que ~20** (39 sont jetés : 15 Kanban, 13 navigateur intégré déjà remplacé par notre Chrome visible, cron/connections/computer_use/xAI/vidéo, doublons TTS/`message_agent`).
3. **Presque toutes les briques techniques sont déjà compilées dans `bipbridge`** (`Cargo.toml` : `reqwest` HTTP/2+SSE, `rusqlite` SQLite embarqué, `tokio`, `serde_json`, `yaml-rust2`, `aes-gcm`/`fernet`, `regex`, `glob`, `oxc_*`, `psl`, `chrono-tz`, `pdf-extract`/`quick-xml`/`calamine`).
4. **En intégrant la boucle d'agent dans `bipbridge`**, on supprime d'un coup : le processus Python Hermes (372–522 Mo), les 87 sessions MCP HTTP internes + 14–27 % de CPU au repos (appels directs en mémoire entre agent et pont), les 17 sous-processus `bip-browser-mcp` (43 Mo, déjà écrit en Rust dans `src/browser_mcp.rs`), les 3 profils de réserve « spares » (36 Mo + bug 3 req/s), les 27 patchs à maintenir et tout appel vers Nous Research.
5. **Résultat attendu** : **1 seul binaire Rust à ~25–45 Mo de RAM anonyme au repos** (bien sous la cible `≤ 100 Mo`), **< 1 % CPU au repos**, zéro fuite après les tours, même ou meilleur budget jetons avec cache de prompt stable à ~99 %, et reprise automatique sans perte des places existantes.

**Arbitrages validés par Alex (10/12) :**
- **`image_generate` gardé** (exposé à l'agent uniquement quand un fournisseur/modèle capable est configuré : ~80 lignes Rust, 0 jeton gaspillé sinon).
- **`cronjob_manage`, `manage_connections` et `computer_use` d'Hermes jetés** : les routines (`routine_schedule` + `routine_trigger` dans `routines.rs`) et les connecteurs (`connectors.rs`) sont **déjà 100 % dans le pont** (`cronjob` et `connections` sont déjà coupés dans Hermes) ; pour un futur *computer use* sur Mac, on passera par l'app macOS (API macOS), pas par le X11 Linux d'Hermes.
- **Import d'Hermes externe (`own-hermes-import` / `place_import.rs` / `to_place.py`) retiré** à l'étape 3 (ainsi que le mode pont branché sur un Hermes externe). La **migration automatique sans perte des places BipAgents existantes** reste bien sûr 100 % assurée.

---

## 1. Inventaire exact : ce qu'on garde, ce qu'on jette, et ce que ça devient en Rust

### A. Architecture : avant vs après

| Composant | Aujourd'hui (`int-1.2.2b`) | Cible (1 programme Rust `bipbridge`) |
|---|---|---|
| Moteur d'agents | Gateway Python `hermes` (372–522 Mo + 25 Mo/agent utilisé) | Module interne `bridge-rs/src/agent_runtime/` (état libéré en fin de tour) |
| Communication pont ↔ agent | HTTP + SSE `/v1/runs`, `/api/sessions` (`hermes.rs`) + socket Unix `gateway.sock` (`hermes_control.rs`) + sous-processus CLI `hermes` | Trait interne `AgentEngine` appelé directement en mémoire (même flux d'événements pour `runs.rs` et `live_turns.rs`) |
| Outils du pont (8 serveurs MCP HTTP) | 87 sessions HTTP SSE (`bipagents`, `_files`, `_pay`, `_vault`, `_connectors`, `_checkout`, `_link`, `bipconn_*`), polling toutes les 5 s (14–27 % CPU) | Appels Rust directs en mémoire (0 boucle locale, 0 polling, 0 latence sérialisation). Seuls les MCP **externes** ajoutés par l'utilisateur (ex. Home Assistant) gardent un client MCP HTTP/stdio |
| Navigateur visible (`stealth`) | 17 sous-processus stdio `bip-browser-mcp` (43 Mo) | Appel direct de `src/browser_mcp.rs` dans `bipbridge` (0 processus stdio) ; le conteneur Chrome par agent reste inchangé |
| Profils de réserve (`agent_pool.rs`) | 3 spares pré-chauffés (36 Mo + bug reconnexion 3 req/s) | Supprimés : créer un agent = écrire son dossier profil sur disque (< 50 ms) |
| Espaces dédiés agents de projet (`spaces.rs`) | 1 gateway Python Hermes supplémentaire par agent de projet (+150 Mo chacun) | Même binaire Rust + conteneur Podman isolé par agent + contexte profil/coffre/disque étanche (zéro état partagé) |
| Copie coffre agent (`vault.rs`, `hermes_copies.rs`) | Sous-processus Python `agent/vault_store.py` (`HERMES_SCRIPT`) + double copie `vault.json.enc` | Lecture/déchiffrement natif Rust (`aes-gcm` / `fernet` déjà dans `Cargo.toml`) — plus de sous-processus Python |
| Distribution & mises à jour Hermes | `shared_hermes.py` (1 199 L), `to_bipagents.py` (1 099 L), `hermes_auto.py`, `hermes-prebuilt.yml` (3 Go), 27 patchs (8 664 L) | **Supprimés entièrement** à l'étape 3 (un seul binaire `bipbridge` livré) |

### B. Outils intégrés d'Hermes (60 dans `tool_kinds.rs:691-702`) : 21 gardés, 39 jetés

#### Ce qu'on GARDE et porte en Rust (22 outils cœur)
1. **Recherche & lecture web (2)** :
   - `web_search` : client `reqwest` (fournisseur configuré : Brave / Tavily / Exa / fallback DuckDuckGo) + contrôle silencieux de sûreté (`site-approvals-removed`).
   - `web_extract` : `reqwest` + extraction texte propre HTML → Markdown (plus contrôle silencieux, zéro carte d'approbation de site).
2. **Terminal & exécution en bac à sable Podman (3)** :
   - `terminal` : `podman exec` dans le conteneur sandbox de l'agent (`ghcr.io/bipagents/bipagents-sandbox`), `export TZ=<zone>` dynamique [patch 0008], détection OOM cgroup v2 (`memory.events`) + `/run/bipagents/stopped/<uid>.json` [patch 0031], garde-fou commandes dangereuses (`pattern_key` [patch 0036]), **zéro carte d'approbation inutile en navigation/achat** (`site-approvals-removed` : 1 carte max au paiement).
   - `process_manage` : suivi / lecture / arrêt des commandes longues dans le conteneur.
   - `execute_code` : kernel Python persistant dans le conteneur sandbox (sonde de vie toutes les 5 s + détection OOM [patch 0031]).
3. **Fichiers dans le bac à sable / espace (4)** :
   - `read_file`, `write_file`, `patch`, `search_files` (exécutés dans le conteneur sandbox ou le dossier autorisé de l'agent ; fermés aux agents famille/projet sur le disque hôte selon `tool_access.rs:6-8`).
4. **Coffre navigateur (1)** :
   - `browser_vault` : remplissage identifiants & coordonnées via CDP (`tokio-tungstenite` déjà dans `Cargo.toml`) directement sur `browser.cdp_url` avec ré-attachement dynamique après arrêt du navigateur [patch 0005], mode `vault_only` natif [patch 0007], classifieur coordonnées FR/EN (`full_name`, `phone`, `email`, champs optionnels) [patch 0017], et masquage strict des secrets (`«redacted-vault-secret»`) sur tous les retours MCP/navigateur [patch 0013].
5. **Vision & génération d'images (2)** :
   - `vision_analyze` : appel multimodal via `reqwest` sur le modèle configuré (ou modèle auxiliaire `auxiliary.vision` si défini, respectant `model.supports_vision`).
   - `image_generate` : appel API image compatible OpenAI (`/images/generations` ou fournisseur configuré), exposé uniquement quand un modèle image est configuré (0 jeton sinon).
6. **Mémoire, historique & suivi d'étapes (3)** :
   - `memory` : lecture/écriture `memories/MEMORY.md` (2 200 car.) et `memories/USER.md` (1 375 car.) séparés par `\n§\n` avec `flock`, snapshot quotidien `memories/.prompt-day.json` + note de diff dans `api_content` [patch 0023], blocage écriture en tour invité [patch 0018].
   - `session_search` : requête SQLite directe sur `state.db` (`rusqlite` déjà embarqué).
   - `todo_list` : état en mémoire + émission immédiate de `todo.updated` (contenu expurgé des secrets) [patch 0026].
7. **Compétences (3)** :
   - `skills_list`, `skill_view`, `skill_manage` : lecture/édition `skills/<name>/SKILL.md`, catégories compactes [patch 0009], marquage `[optional]` (`metadata.hermes.optional: true`) [patch 0037], pas d'exécution de scripts/hooks hôte (`profile_guard.py`).
8. **Interaction & délégation (2)** :
   - `clarify` : pause du tour (`clarify.request` / `clarify.settled`, timeout 3 600 s, réponse vide = `"\0skipped"`).
   - `delegate_task` : sous-agent Rust asynchrone dans le même binaire (événements `subagent.start` / `subagent.complete`, livraison fiable vers la session parente [patch 0032], respect du budget coût/jetons, et support du routage de la conversation principale voulu en 1.2.2 par `long-work-background.md`).
9. **Découverte & régime d'outils (3)** :
   - `tool_search`, `tool_describe`, `tool_call` : diffère les outils rares, garde en vue `!name` [patch 0009], préfixe fixe `tools.order_first` [patch 0022], zéro compteur dynamique dans les descriptions [patch 0009], maintien en fin de liste des outils différés déjà appelés dans l'historique [patch 0035], et `tool_diet::reroute` intégré.

#### Ce qu'on JETTE (38 outils + briques Hermes inutilisées)
- **Kanban (15 outils)** : `kanban_*` — jamais utilisé.
- **Navigateur intégré Hermes (13 outils)** : `browser_navigate`, `browser_snapshot`, `browser_click`, `browser_type`, `browser_scroll`, `browser_back`, `browser_press`, `browser_get_images`, `browser_vision`, `browser_console`, `browser_cdp`, `browser_dialog`, `browser_exec` — déjà remplacé par notre navigateur visible `stealth` (patch 0007).
- **Cron & Connections Hermes (2 outils)** : `cronjob_manage` (déjà coupé : les routines tournent dans `bridge-rs/src/routines.rs` via `routine_schedule` / `routine_trigger`), `manage_connections` (déjà coupé : connecteurs dans `bridge-rs/src/connectors.rs`).
- **Hors périmètre / Nous / xAI (6 outils)** : `computer_use` (X11 Linux d'Hermes ; un futur *computer use* Mac passerait par l'app macOS), `x_search`, `video_analyze`, `video_generate`, `xai_video_edit`, `xai_video_extend`.
- **Doublons (2)** : `text_to_speech` (remplacé par `create_audio`/`create_podcast`), `message_agent` intégré (remplacé par celui du pont [patch 0016]).
- **Fournisseurs & connexions modèles (décision Alex 10/12)** :
  - **API** : OpenAI (`api.openai.com/v1`), Anthropic (`api.anthropic.com/v1/messages`, protocole natif), Gemini (`generativelanguage.googleapis.com/v1beta/openai`), xAI (`api.x.ai/v1`), Mistral (`api.mistral.ai/v1`), plus EUrouter, DeepSeek, OpenRouter et `custom`/local.
  - **OAuth (comptes personnels, sur installations personnelles)** : OpenAI (`openai-codex` / ChatGPT Plus/Pro, PKCE / device-code), Anthropic (Claude Pro/Max, PKCE `sk-ant-oat…`), Gemini (OAuth Google quota perso type `solstice` / Cloud Code Assist), xAI (`xai-oauth` via `accounts.x.ai`, abonnement SuperGrok / X Premium+). *Mistral n'a pas d'OAuth abonnement public pour l'API à ce jour (Le Chat / Vibe sont séparés de Mistral Studio : clé API uniquement).* Jetons + rafraîchissement stockés en mode `0600` dans `auth.json` (compatibles avec les `auth.json` existants à la migration). La garde **Google Limited Use** (`outside_model.rs` / `limited_use.rs`, 09/12) reste intacte : aucune donnée Gmail/Calendar/Drive n'est envoyée vers un compte OAuth personnel.
- **Plateformes, import & services Hermes jetés** : Nous Portal, catalogue de plugins en ligne, `nous.guest`, `model_catalog`, `no_nous.rs`, messageries (Telegram/Discord/Slack/WhatsApp), CLI interactive utilisateur, `Bot Chat` FIFO local [patch 0021], `cronwatch.rs`, import d'un Hermes externe (`place_import.rs`, `to_place.py`, `existing.py`), et mode pont branché sur un Hermes externe.

### C. Sort des 27 patchs actifs (`hermes/patches/0005`..`0037`)

| Patch(s) | Rôle aujourd'hui | Devient en Rust |
|---|---|---|
| `0005`, `0007`, `0013`, `0017` | Coffre navigateur CDP, `vault_only`, masquage secrets MCP, champs coordonnées FR/EN | Module `agent_runtime/browser_vault.rs` + filtre de masquage obligatoire sur tout retour d'outil |
| `0008`, `0015` | `TZ` dynamique dans terminal + ancrage `<!--bip:now ...-->` (prompt statique) | Injecté nativement dans `terminal.rs`, `prompt.rs` (`NOW_LINE_HINT`) et aperçus `state.db` |
| `0009`, `0022`, `0023`, `0035`, `0037` | Cache de prompt ~99 % (`!name`, `order_first`, mémoire gelée par jour + notes, `instructions_as_note`, outils appelés en queue, `[optional]`) | Construit nativement dès le départ dans `agent_runtime/prompt.rs` et `tools.rs` |
| `0010`, `0011`, `0025`, `0027` | Résilience modèles (réponses vides, balises d'outils fuitées, plancher `low` GLM titres, `:` en français, déblocage refus `content_filter`) | Module `agent_runtime/llm.rs` (client OpenAI-compat streaming testé sur GLM-5.3 Flash, DeepSeek V4.1 Flash et modèle local) |
| `0016`, `0021`, `0028`, `0029`, `0032`, `0033` | Contournements du gateway Hermes (`message_agent` en double, vol `Bot Chat`, lock MCP par session, livraison `delegate_task`, réveil `reload-plugins`) | **Disparaissent par construction** (appels outils in-process concurrents par session, pas de FIFO `Bot Chat`, pas de gateway séparé). Seul le client MCP externe garde le multiplexage par session (`0028`/`0029`) |
| `0018`, `0024` | Sécurité tours invités (`guest_turn` fail-closed, zéro `USER.md`/écriture) & `closed_tools` sans casser le cache | Contrôle d'accès natif dans `agent_runtime/dispatch.rs` et `prompt.rs` |
| `0020`, `0026`, `0036` | Événements SSE `model.usage` par appel, `todo.updated`, `pattern_key` sur `approval.request` | Émis nativement sur le canal interne `RunEvent` consommé par `runs.rs` |
| `0031` | Détection OOM conteneur + `/run/bipagents/stopped/<uid>.json` + sonde 5 s | Intégré dans `agent_runtime/sandbox_exec.rs` |

---

## 2. Budget mémoire, CPU et jetons (mesures de référence et cible)

### Mémoire & CPU au repos (source : `memoire-au-repos.md`, 09/12, Hetzner cx23)
- **Aujourd'hui (5 agents + 3 spares + hub)** : **372 Mo** Hermes + **141 Mo** pont (dont **20 Mo anon**) + **~20 Mo** `bip-browser-mcp` = **~533 Mo** de programmes (slice 684 Mo) et **13,7 % CPU au repos**. À 12 agents après 3 tours : **522 Mo** Hermes (457 anon) + **43 Mo** stdio + **28 % CPU au repos**.
- **Cible 1 programme Rust (`bipbridge` unique)** :
  - **≤ 100 Mo** exigé — estimation réaliste : **~25 à 45 Mo de RAM anonyme** (pont 20 Mo + runtime agent + caches SQLite légers, 0 processus Python, 0 `bip-browser-mcp`, 0 spare, état d'un tour libéré dès `run.completed`).
  - **CPU au repos** : **< 1 % d'un cœur** (fin des 87 flux MCP HTTP et du polling 5 s `CHECK_SECONDS`).
  - **Création d'agent** : **< 100 ms** (vs 21–23 s avant patch 0033, et 0 spare à maintenir).

### Jetons par appel et cache de prompt (sources : `token-lab-results.md`, `budgets.json`, `hermes/patches/README.md`)
- **Références mesurées dans le dépôt (GLM-5.3 Flash / EUrouter)** :
  - Base 24/10 (avant cure) : **~19,3k** jetons d'entrée/appel (système ~7,1k, outils ~11,8k).
  - Après cure phase 2 (26/10, patch 0009) : **14,8k** jetons/appel (`−24 %` jetons totaux, `−25 %` coût).
  - Après stabilisation cache (v0.22.5 / v0.23.1, patchs 0022/0023) : **99,7 % à 100 %** de cache hit au 1er appel de la 3ᵉ nouvelle conversation (plancher `budgets.json` : `0,99 − 0,15`), **88,7–94,7 %** de cache global sur le scénario.
  - Budget Carnet v2 (`carnet-baseline.json`) : total outils ≤ **1 622** jetons, par catégorie ≤ **1 226–1 511**.
- **Engagement Rust** : mesurer d'abord la base exacte sur `int-1.2.2b` avec `token-lab` (même labo Hetzner cx23, même scénario), puis vérifier que le moteur Rust consomme **≤ la base** (et vise un gain supplémentaire en supprimant le verbiage système inutile d'Hermes) avec un taux de cache **≥ 95 %** sur la 3ᵉ conversation.

---

## 3. Migration sans perte des places existantes

Règle (`no-compat-window.md`) : pas de double moteur maintenu sur la durée après la bascule, mais une **reprise automatique en une passe** au redémarrage de la mise à jour (avec sauvegarde `restic` / instantané avant bascule et tests dédiés sur `--upgrade` et `--hermes-move`).

| Donnée sur une place existante | Emplacement actuel | Reprise automatique par le programme Rust |
|---|---|---|
| **Conversations & historique** | `~/.hermes/profiles/<agent>/state.db` (+ `spaces/<agent>/state.db`) | **Zéro conversion destructive** : le moteur Rust lit et écrit directement le **même schéma SQLite** (`sessions`, `messages`, `STATE_DB_READS` de `threads/source.rs`), y compris `bridge.db` (`thread_segments`, `watched_runs`). |
| **Mémoire & connaissances** | `memories/MEMORY.md`, `memories/USER.md`, `.prompt-day.json`, `knowledge/**` | Lus et écrits **au même format** (`\n§\n`, `flock`, limites 2 200 / 1 375 car.). |
| **Compétences** | `skills/<name>/SKILL.md` | Relus directement au même format YAML frontmatter + Markdown (`optional: true`). |
| **Coffre (identifiants, coordonnées, cartes)** | Coffre maître du pont (`<data>/vault/`) + copies Hermes (`vault/{vault.json.enc, vault.key}`) | Migration one-shot en Rust : déchiffre les éventuels items présents uniquement dans une copie Hermes (`vault.json.enc` + `vault.key` via `fernet`/`aes-gcm`), les fusionne dans le coffre maître du pont (hors cartes de paiement héritées, conformément à `vault-cards.md`), puis supprime les copies Python devenues inutiles. |
| **Profils, réglages, personnalité, modèles** | `config.yaml`, `.env`, `bipagents-settings.json`, `SOUL.md`, `.bipagents-model.json`, `bridge.toml` | Relus directement par `bipbridge` (mêmes fichiers, `yaml-rust2`). Les agents précédemment en `spaces/<agent>/` gardent leur répertoire de données/volumes/sandbox mais tournent sans gateway Python supplémentaire. |
| **Routines, Carnet, partages, famille, connecteurs** | Déjà dans `~/.local/share/hermes-bridge/` (`routines.json`, `connectors/`, `family-agent.json`, `agent-shares.json`…) | **Déjà 100 % dans le pont** : aucun changement. |
| **Import de son propre Hermes** | `place_import.rs`, `to_place.py` | **Retiré** à l'étape 3 (décision Alex 10/12). Seule la **migration automatique sans perte des places BipAgents existantes** est conservée. |
| **Services système & disque** | `hermes-gateway*.service`, `bipagents-hermes.service`, `bipagents-space-*.service`, `/opt/bipagents/hermes/` | À la mise à jour : drainage des tours en cours (`drain.py`), arrêt/désactivation des services Hermes, mise à jour de `seat-agent.py` et `place_check.py` (plus d'attente sur `("hermes", "gateway")`), nettoyage des spares et de `/opt/bipagents/hermes/` (libère aussi ~2–3 Go de disque par serveur !). |

---

## 4. Risques identifiés et parades

| Risque | Gravité | Parade concrète |
|---|---|---|
| **1. Différences subtiles de comportement des 3 modèles** (GLM-5.3 Flash, DeepSeek V4.1 Flash, modèle local qui réfléchit) : balises d'outils fuitées, réponses vides, `reasoning_effort`, format streaming SSE | Élevée | Porter intégralement la logique validée des patchs `0010`, `0011`, `0025`, `0027` + tester systématiquement sur les 3 modèles dès l'étape 2 avec un banc de prompts inventés et `cards_lab` / `token-lab`. |
| **2. `browser_vault` & paiement (CDP, iframes PSP, classifieur FR/EN, masquage secrets)** | Élevée | Réutiliser le code de sécurité déjà en Rust (`vault_match.rs`, `card_pay.rs`, `script_shape.rs`, `browser_mcp.rs`) ; valider via `cards_lab.py` (les 6 contrôles : carte, compte, répétition, personne, code unique, pas-deux) et le test de ré-attachement après redémarrage navigateur [0005/0017]. |
| **3. Régression du cache de prompt (coût ×5 à ×10 si le préfixe bouge)** | Élevée | Conception « cache-first » dès la 1ʳᵉ ligne (ordre fixe `tools.order_first`, zéro compteur dynamique, mémoire figée par jour, `NOW_LINE_HINT` + `instructions_as_note`). Vérifié automatiquement par `token-lab` (`cache_breaks.py` + objectif ≥ 95 % sur la 3ᵉ conv). |
| **4. Isolation des agents de projet sans gateway séparé** | Moyenne | Les agents de projet gardent leur propre conteneur Podman (`terminal`/`execute_code`/fichiers isolés), leur propre `state.db`, aucun accès au coffre maître ni aux données personnelles (`guest_turn` / `tool_access`), et des tests dédiés prouvant l'étanchéité. |
| **5. Exécution `terminal` / `execute_code` (Podman rootless, OOM, timeouts)** | Moyenne | Conserver exactement les images `ghcr.io/bipagents/bipagents-sandbox` et les arguments Podman actuels (`sandbox.rs`), implémenter la lecture `memory.events` + `/run/bipagents/stopped/<uid>.json` [0031] et la sonde kernel 5 s. |
| **6. Qualité `web_search` / `web_extract` sans Python** | Moyenne | Mesurer la qualité des résultats en Rust sur des requêtes FR/EN réelles (avec support clé API optionnelle + fallback gratuit) avant de couper Hermes. |
| **7. Faux positif / dérive de la batterie de tests** (`tests_blackbox`, `release-battery.sh`, `seat-agent.py`) | Moyenne | Garder l'interface trait `AgentEngine` derrière un interrupteur caché (`-rustAgent` / `[agent] engine = "rust"`) pendant l'étape 2 pour comparer A/B à iso-environnement ; ne supprimer Hermes et les fakes qu'à l'étape 3 une fois la batterie 100 % verte (zéro test `instable` non expliqué). |
| **8. Licence & attribution Hermes** | Faible | Hermes Agent v0.23.6 est **MIT** (`Copyright (c) 2025 Nous Research`). Conserver la notice MIT dans `LICENSE` / Crédits tant que des formats/prompts dérivés existent ; la 1.3 précise la compatibilité des profils et remercie Nous Research. |

---

## 5. Découpage et estimation

| Étape | Contenu livré | Estimation |
|---|---|---|
| **Étape 1 (faite)** | Inventaire complet (60 outils, 27 patchs, contrats `bridge-rs`, format disque, licence MIT), plan de migration et risques — **en attente du GO d'Alex**. | Fait |
| **Étape 2 — Prototype (branche `agent-rust-proto`, interrupteur caché)** | Trait `AgentEngine` dans `bridge-rs` + boucle LLM streaming (GLM / DeepSeek / local + résilience `0010`/`0011`/`0025`/`0027`) + persistance `state.db` + prompt cache-stable (`0009`/`0015`/`0022`/`0023`/`0035`/`0037`) + appels in-process aux outils du pont et `browser_mcp` + socle minimal (`memory`, `todo_list`, `web_search`, `web_extract`, `terminal`, `read_file`, `browser_vault`, `clarify`, `tool_search`/`tool_call`) + événements SSE (`model.usage`, `todo.updated`, `approval.request`). **Validation sur labo Hetzner cx23 jetable** : conversation, outils du pont, navigateur, 1 approbation paiement (`cards_lab`), 1 routine + **mesures A/B** (RAM, CPU repos, jetons, cache, latence) face à Hermes. | **~4 à 6 jours** de travail agent + vérification labo |
| **Étape 3 — Remplacement complet (branche `agent-rust-full`)** | Reste des outils (`execute_code`, `process_manage`, `write_file`/`patch`/`search_files`, `vision_analyze`, `session_search`, `skills_*`, `delegate_task` + routage conversation principale) + tous types d'agents (guide, famille, projet, partagés/`guest_turn`, `closed_tools`, Live, connecteurs MCP externes) + migration automatique des places existantes (y compris coffre Rust & `own-hermes-import`) + adaptation `seat-agent.py`, `place_check.py`, `installer/` + batterie complète (`release-battery.sh`, `cards_lab`, `upgrade`, `token-lab` sur les 3 modèles) + suppression propre d'Hermes, des 27 patchs, de `shared_hermes.py` et des spares. | **~7 à 10 jours** de travail agent + batterie complète & relecture |

**Total estimé : ~2 à 3 semaines** (hors temps d'attente entre validations d'Alex et relectures de Claude).
