[🇬🇧 English](README.md) · 🇫🇷 Français

# L'installateur BipAgents

Une commande, lancée dans le compte de la personne à qui sont destinés les agents, sans droits d'administrateur :

```bash
curl -fsSL https://raw.githubusercontent.com/BipAgents/BipAgents/stable/install.sh | bash
```

Ajouter `--dry-run` pour voir chaque étape et chaque commande sans rien modifier.

## Ce qu'il fait

1. **Regarde la machine** : système, mémoire, processeur, GPU, Tailscale.
2. **Demande où tourne le modèle**, le plus souvent *pas* sur cette machine :
   - une autre machine du réseau (un PC avec GPU, un Spark, un Mac) : il trouve tout seul les serveurs compatibles
     OpenAI (Ollama, LM Studio, vLLM, llama.cpp…) et liste leurs modèles ;
   - une API dans le cloud avec ta clé : EUrouter (européen, recommandé ; une courte liste des modèles qui marchent
     bien avec BipAgents, GLM-5.3 Flash par défaut, comme dans l'offre tout compris), OpenRouter, OpenAI, Anthropic ou
     Mistral ;
   - cette machine, quand elle a la place.

   Il vérifie que le modèle répond, et s'il lit les images (les photos lui sont alors envoyées telles quelles).
3. **Choisit une installation adaptée** :

   | Profil | Machine type | Modèle | Voix | Navigateur des agents |
   |---|---|---|---|---|
   | Léger (par défaut) | Mac mini 16 Go | ailleurs (réseau ou API) | Pocket (processeur) | à la demande, un à la fois |
   | Local | Mac 24-32 Go, PC avec GPU | sur cette machine | Pocket | à la demande |
   | Costaud | Serveur Linux ≥ 64 Go | ailleurs | Pocket + ton modèle de voix (s'il tourne déjà) | permanent, un par personne |

4. **Installe le moteur Rust** sur une nouvelle installation personnelle de BipAgents 1.3. Tu n’as pas besoin
   d’Hermes. Sous Linux avec Podman, l’installateur vérifie l’image par défaut
   (`localhost/bipagents-sandbox:latest`) dans ton compte habituel, sans droits d’administration. Si elle manque,
   il récupère l’image du projet et vérifie que le conteneur peut écrire dans un dossier de travail temporaire.
   Il conserve l’image déjà présente. Avec Docker ou une image personnalisée, tu fournis l’image toi-même.
   Si le test Podman échoue, l’installation neuve démarre sans terminal, outils de fichiers ni coffre.
   Quand Podman et le réseau sont disponibles, `bipagents update` vérifie de nouveau l’image et la récupère
   si elle manque. Ce contrôle n’active ni les outils ni le coffre sur les profils existants.
5. **Crée les premiers agents**, que la personne nomme elle-même, à partir de genres (Quotidien, Bien-être, Finances, Maison, Travail, Apprendre,
   Créatif, Tech) ou « Autre » sur mesure (son rôle, son ton, ses règles, sa langue et sa couleur, décrits par la personne), chacun avec une personnalité de départ (`SOUL.md`) et inscrit au Bot Mode pour qu'ils se parlent.
6. **Met en place les voix** (Pocket TTS, un serveur par machine, partagé par tous) et **le bridge** (un seul
   programme en Rust : les binaires de cette version téléchargés depuis la release GitHub `bridge-<clé>` et vérifiés
   avec son `SHA256SUMS` signé (`SHA256SUMS-macos` sur un Mac, dont la version sort jusqu'à deux heures après),
   dans `~/.local/share/bipagents/bridge/<clé>/` ; sa config dans
   `~/.config/bipagents/bridge.toml`, clés générées, sa porte sur le réseau local), en services qui démarrent seuls :
   launchd sur macOS, services utilisateur systemd sur Linux. Il existe des binaires pour Linux x86_64 et ARM64
   (Windows fait tourner BipAgents dans WSL2) et macOS ; sur une autre machine, l'installateur s'arrête avant de
   changer quoi que ce soit, et prend un bridge compilé sur place avec
   `BIPAGENTS_BRIDGE_BUILD=<dossier de bipbridge, bip-browser-mcp et bip-egress>` (`cargo build --release` dans `bridge-rs/`).
   `bipagents bridge` dit quelle version tourne ; `bipagents bridge rust` la retélécharge et la redémarre.
7. **Donne à chaque agent son navigateur visible** (Linux avec podman, si tu le veux) : un vrai Chrome sur un bureau à
   lui, que tu regardes en direct dans la conversation ou le « Bureau » et reprends en main depuis l'app (derrière
   Face ID ou le verrouillage du téléphone), et dans lequel le coffre
   remplit les mots de passe sans que l'agent les voie. Voir [`browser/`](../browser/README.md).
8. **Publie l'installation sur le tailnet** (`tailscale serve`, jamais sur Internet). S'il n'en a pas le droit (le
   compte d'une autre personne sous Linux), il affiche les commandes pour l'administrateur.
9. **Affiche un seul QR code** : scanné dans l'app, il ajoute tous les agents de l'installation.

## Sur un serveur loué (VPS)

L'installateur reconnaît un serveur loué (Hetzner, OVH, Scaleway, AWS…) : pas de porte sur un réseau local, et le
modèle dans le cloud proposé en premier. Le serveur se prépare d'avance avec un fichier cloud-init : voir
[BipAgents sur un serveur loué](../docs/vps.fr.md).

Sur une place de l'offre tout compris (`--cloud` avec les réglages du guichet), la place se sauvegarde selon
l'activité (restic) : un minuteur regarde toutes les 5 minutes, sauvegarde quelques minutes après un changement (au plus
15 minutes de retard tant que la personne continue), rien tant que rien ne bouge, une fois par jour quand même ;
`bipagents backup` sauvegarde tout de suite. Chiffrée avec une clé faite sur la place et gardée par les téléphones de la
personne, envoyée au guichet, qui ne peut pas la lire. Après une panne, la place déménage sur un autre serveur et le
téléphone lui redonne sa clé.

## Sur Windows

Windows 11 (22H2 ou plus récent), dans PowerShell ouvert en administrateur :

```powershell
irm https://raw.githubusercontent.com/BipAgents/BipAgents/stable/install.ps1 | iex
```

Les agents vivent dans **WSL2** (Ubuntu), installés exactement comme sur un serveur Linux — bacs à sable, voix et
navigateurs compris. `install.ps1` prépare ce dont Windows a besoin, chaque étape seulement si nécessaire, puis y lance
cet installateur :

- WSL2 et Ubuntu (Ubuntu demande un nom d'utilisateur et un mot de passe Linux la première fois ; Windows peut
  demander un redémarrage : relance la commande ensuite) ;
- le réseau de WSL est le **miroir** de celui de Windows (`networkingMode=mirrored` dans `%USERPROFILE%\.wslconfig`) :
  le réseau local atteint la porte du bridge, et un serveur de modèle qui tourne sous Windows (LM Studio, Ollama…) est
  trouvé sur `127.0.0.1` ;
- dans Ubuntu : systemd, git, curl, podman, et le « linger » ;
- le **Tailscale de Windows**, connecté (installé avec winget si tu es d'accord) : il publie les agents sur ton
  tailnet — l'installateur le pilote depuis WSL ;
- une **tâche « BipAgents » à l'ouverture de session** qui garde WSL éveillé (Windows l'arrête dès qu'aucune fenêtre
  ne s'en sert).

Garde le PC allumé et éveillé (Paramètres › Système › Alimentation : jamais de veille sur secteur) ; les agents
démarrent quand tu ouvres ta session Windows. Mise à jour : `wsl -d Ubuntu-24.04 -- bash -lc 'bipagents update'`.
Une autre distribution : `$env:BIPAGENTS_DISTRO = '…'` avant la commande. Enlever : désinstalle BipAgents dans Ubuntu
(plus bas), puis `Unregister-ScheduledTask BipAgents` (et `wsl --unregister Ubuntu-24.04` pour supprimer Ubuntu avec
tout ce qu'il contient).

Un Hermes installé sous Windows même (l'assistant d'agents du RTX Spark, l'`install.ps1` de Hermes) n'est pas
utilisé : ses agents tournent sans bac à sable, et le bridge ne tourne pas encore sous Windows. Il reste tel quel, à
côté de BipAgents.

## Si tu as déjà Hermes

Une nouvelle installation 1.3 fonctionne à côté de ton Hermes. Tu sélectionnes les profils à afficher dans
l’app, y compris ton profil principal si tu le souhaites. Les deux moteurs peuvent ajouter des conversations et
des souvenirs à ces profils. BipAgents conserve les réglages et les clés de ton Hermes. Il ne redémarre pas
ta passerelle et ne met pas ton Hermes à jour. Les routines et les outils externes restent dans Hermes.
Les profils créés plus tard dans Hermes ne sont pas ajoutés automatiquement.

Sous Linux, l’installation à côté d’Hermes, la bascule vers Rust et les mises à jour d’une installation Rust
vérifient l’image Podman par défaut dans ton compte. Ce contrôle ne touche pas à `~/.hermes`. En cohabitation,
tes agents ont besoin d’un espace isolé pour exécuter des commandes ou du code. Sans cet espace, ils peuvent
toujours créer, modifier et t’envoyer des fichiers depuis leur dossier de travail. Sous Linux, installe Podman
puis lance `bipagents update` pour récupérer l’image par défaut. Dès que l’espace isolé est disponible,
le terminal revient au tour suivant. Sur Mac, les profils locaux utilisent le bac à sable du système.

## Le Carnet

Chaque agent note ce qui compte dans le Carnet de la personne, gardé par le bridge en pages Markdown dans son dossier de
données (`notebook/carnet/`, exportable vers Obsidian depuis l'app). Un rangement de nuit avec un petit modèle rattrape
ce que les agents ont manqué, seulement quand il y a quelque chose à ranger et sous un plafond mensuel
(`[notebook] monthly_cap`, 0,10 € par défaut) ; voir docs/self-hosting.fr.md.

## Mettre BipAgents à jour

`bipagents update` (ou `curl -fsSL https://raw.githubusercontent.com/BipAgents/BipAgents/stable/install.sh | bash -s --
update`, comme `bash ~/BipAgents/install.sh update`) met à jour l'installation de ce compte. `bipagents` seul liste ses
commandes (update, qr, voice, hermes-auto-update, hermes-update, bridge, family add, export, resume, send, backup,
browser-refresh, encrypt, uninstall) ; l'installateur le met dans `~/.local/bin`. Il montre ce qui est nouveau, relance
seulement ce qui a changé (le bridge, les voix des Bips quand c'est ce compte qui les fait tourner, les navigateurs des
agents quand leur image a changé : reconstruits, profils gardés), et applique les réglages qu'une nouvelle
installation pose maintenant (`installer/bipinstall/migrations.py` : par exemple les commandes à risque qui te demandent
toujours ton accord). Il propose ensuite de mettre à jour aussi les autres
installations de la machine (celles de la famille), chacune dans son compte, après ton mot de passe sudo, demandé une
seule fois (`--all` : sans demander) ; lancé depuis un compte administrateur sans installation à lui, il met à jour les
voix des Bips de ce compte et les autres. Ce qui ne peut pas se faire ainsi arrive sous forme de commandes à lancer (la
mise à jour de Hermes). Des modifications locales dans `~/BipAgents` qui la bloquent sont montrées avec les commandes pour les mettre
de côté.

La première fois, il propose de le faire chaque nuit à 4 h 30 (un minuteur de ce compte, `install.sh update --auto` :
sans questions ; `systemctl --user disable --now bipagents-update.timer` l'arrête). `--check` dit seulement ce qui est
nouveau. Si tu avais branché BipAgents 1.2 sur ton Hermes, la mise à jour conserve ce fonctionnement.
Quand tu souhaites passer à la cohabitation, lance `bipagents switch-rust --keep-hermes`. La bascule restaure
les anciens réglages de ton Hermes sur disque. Ta passerelle les relira à son prochain démarrage.

Le navigateur des agents n'attend pas ces mises à jour : chaque nuit, un minuteur à lui (`bipagents-refresh-browser`)
regarde si Chrome ou les paquets de l'image ont des correctifs de sécurité et, seulement alors, reconstruit l'image et
la met en place sans interrompre un navigateur en service (`browser/README.fr.md`, « Rester à jour »). Les places de
l'offre l'ont aussi.

## Déménager sur une autre machine

L’import d’une archive (`bipinstall/moving.py`) installe encore Hermes et ses correctifs, même en 1.3.

D'un serveur loué vers un ordinateur à la maison, d'un hébergeur vers un moins cher, ou l'inverse : tout suit. Le
caractère, la mémoire, les compétences, les conversations, les routines et les fichiers de tes agents. Les réglages de
Hermes et la clé de ton modèle. Les clés des téléphones et les notifications. Le coffre, les données partagées, les liens
de la famille et les connexions des navigateurs.

1. Sur l'ancienne machine : `bipagents export --moving`. Il écrit un seul fichier chiffré
   (`~/bipagents-<machine>-<date>.bipagents`), affiche une fois sa phrase secrète, puis arrête l'installation à cet
   endroit, pour qu'aucune routine ne tourne en double. `bipagents resume` la relance si tu changes d'avis.
2. Pour que tes téléphones n'aient rien à faire : dans l'admin de Tailscale, renomme l'ancienne machine (`aibox-old`)
   et donne son nom à la nouvelle. Même nom et mêmes ports : l'app retrouve ses agents toute seule. Sinon, tu scannes un
   nouveau QR code à la fin.
3. Copie le fichier sur la nouvelle machine (`scp`), puis lance dessus, dans le compte qui gardera les agents :
   `curl -fsSL https://raw.githubusercontent.com/BipAgents/BipAgents/stable/install.sh | bash -s -- import <fichier>`. Il
   demande la phrase secrète et installe BipAgents et Hermes pour le processeur de cette
   machine. Il remet tout en place en ajustant les chemins, les ports, le nom sur le tailnet et le réseau local,
   démarre tout et vérifie que les agents répondent.
4. Une fois que tout marche sur la nouvelle machine, `bipagents uninstall --all` sur l'ancienne efface l'ancienne copie.

Le fichier va d'une machine à l'autre comme tu le copies : rien ne passe par quelqu'un d'autre. Qui a le fichier **et**
sa phrase secrète peut faire tourner tes agents : garde-les séparés. Sans `--moving`, `bipagents export` est une
sauvegarde : l'installation continue de tourner. Ne sont pas copiés : le code et les environnements de Hermes
(réinstallés), les caches, les journaux et les caches des navigateurs.

Ce qui peut te demander quelque chose après :
- **Un modèle sur ton réseau local.** S'il n'est pas joignable depuis la nouvelle machine, c'est signalé à la fin : choisis-en un autre dans
  l'app.
- **Des sites qui redemandent une connexion.** Certains le font depuis une nouvelle adresse.
- **La perte du bac à sable.** Vers un Mac, ou un Linux sans podman, les agents n'ont plus de terminal, d'accès aux
  fichiers, de coffre ni de navigateur tant qu'il n'y en a pas.

## Mettre Hermes à jour sur une installation 1.2

Ces instructions concernent les installations où Hermes fait encore tourner les agents pour BipAgents.
En cohabitation, tu gères toi-même les mises à jour de ton Hermes.

**Tout seul, avec BipAgents** (activé par défaut ; l'installeur le demande une fois) : chaque `bipagents update`,
celui de la nuit compris, met Hermes à jour vers la version sur laquelle BipAgents est construit et testé (jamais la
dernière de Hermes), comme `--to-bipagents` plus bas : sauvegarde d'abord, tous les correctifs, vérifications, tout
remis comme avant tout seul au moindre échec. Un Hermes qu'il ne peut pas mettre à jour sans risque (un fork, des
commits ou des changements de code à toi, une gateway lancée à la main) est laissé tel quel, avec une seule note qui
dit pourquoi ; de même pour ton propre Hermes quand son code a des changements dans des fichiers que les correctifs de
BipAgents touchent, ou quand tu as refusé les correctifs de BipAgents (la mise à jour les pose tous). Une mise à jour
qui n'est pas passée n'est pas retentée toute seule avant la prochaine version de Hermes de BipAgents ; une mise à jour
coupée en cours (un arrêt de la machine) est remise comme avant à la mise à jour suivante. `--undo-move` le désactive
aussi. `bipagents hermes-auto-update off` le désactive, `on` le réactive ; à l'installation,
`--no-hermes-auto-update`.

À la main, quand tu veux : `bipagents hermes-update`. Avant de toucher à quoi que ce soit, il dit quels
correctifs BipAgents s'appliquent encore sur la nouvelle version (vérifié sur une copie). Puis il retire nos
correctifs, lance `hermes update` (sa sauvegarde, ses dépendances), remet les correctifs qui s'appliquent,
redémarre les agents (le hub et leurs espaces) et vérifie que chacun répond. Si un agent ne répond plus, il propose
de revenir à la version précédente. `--check` vérifie sans rien changer. Quand une mise à jour de BipAgents
apporte un nouveau correctif, `--fixes-only` le pose sur le Hermes que tu as, sans mettre Hermes à jour, puis
redémarre et vérifie les agents.

**Ton propre Hermes** (installé avant BipAgents) : seuls les correctifs que tu as choisis sont remis ; ceux que
BipAgents a ajoutés depuis te sont proposés, avec une question, quand ils vont sur ta version (`--fixes-only`, et
`bipagents update` quand les correctifs changent ; un refus est retenu). Quand ton Hermes n'est pas la version sur
laquelle BipAgents est construit et testé, `--check` le dit, et `bipagents hermes-update --to-bipagents` le met à
jour vers cette version avec tous les correctifs : il montre le plan et demande, sauvegarde d'abord
(`~/.local/state/bipagents/hermes-move/<heure>/` : conversations, profils, mémoire, compétences et réglages, le code
de Hermes et son environnement tels quels), attend les tours en cours, arrête les gateways (le hub et les espaces de
tes agents), lance l'installeur de Hermes de cette version (`--commit` : ses dépendances et ses migrations, comme une
installation neuve), pose tous les correctifs, vérifie que ton modèle et tes réglages n'ont pas bougé, redémarre et
vérifie chaque agent. Au moindre échec, tout est remis comme avant tout seul. `--undo-move` défait une mise à jour
terminée (plus possible une fois les agents sur le moteur de BipAgents, depuis la 1.3 : ce qu'ils ont écrit depuis
serait perdu).

## Désinstaller

`bipagents uninstall` retire les services, la publication
sur le tailnet et la config du bridge, en gardant les données des agents dans `~/.hermes`. `--all` supprime aussi
Hermes et ces données, après confirmation. `--dry-run` montre ce qui serait retiré.

## Les voix : les Bips, et ton propre modèle de voix

Les voix des Bips (Kyutai Pocket TTS, sur le processeur, en français, anglais, espagnol et allemand) sont toujours
installées : elles sont légères et répondent presque instantanément. **Ton propre modèle de voix** peut parler à leur
place pour certains usages : tout serveur qui tourne déjà sur la machine ou le réseau local avec le
`POST /v1/audio/speech` d'OpenAI — Fish Audio Drama 3 sur audio.cpp (`tts/drama3/`), Kokoro, Kyutai… Rien n'est
installé pour lui : l'installateur en cherche un (port 8099 d'audio.cpp, 8880 de Kokoro, 8097 de Kyutai) et demande
pour quoi il parle — le **Live**, les **réponses vocales** à tes notes vocales, la **lecture** des messages et des
rapports. Les Bips parlent pour le reste, et prennent le relais quand il ne répond pas.

- `--voice-server http://192.168.1.20:8880` donne son adresse ; `--voice-uses live,replies` ce pour quoi il parle.
- `bash ~/BipAgents/install.sh voice` en branche un plus tard (ou le change, `--off` pour revenir aux Bips), dans
  chaque compte dont le bridge doit s'en servir. Dans l'app : chaque agent › Voix › « Ton modèle de voix » (« Voix 1,
  Voix 2… »), et Réglages › Voix › « Ton modèle de voix » pour ce pour quoi il parle.

## Plusieurs personnes sur une machine

**Une installation par personne, chacune dans son propre compte.** Chacun a son bridge, son moteur, ses agents, sa
mémoire, ses fichiers et ses sessions de navigateur, séparés par le système : les agents de l'un ne peuvent pas lire
ceux de l'autre. Toutes les installations tournent en même temps sur la même machine, chacune sur son bloc de dix
ports (8640 pour la première, puis 9200, 9210…).

Ce qui est partagé : le modèle et les voix (Pocket, et un modèle de voix qui tourne déjà sur la machine ou le réseau, voir
plus haut). Chaque installation envoie ses propres notifications par le relais de notifications de Kerfy Studio
(`[push] service_url`).

### Qui lance quoi, depuis quel compte

| | Qui | Quel compte | Quoi |
|---|---|---|---|
| Une fois | L'administrateur | Le sien (avec `sudo`) | `bash ~/BipAgents/install.sh` — sa propre installation, comme d'habitude |
| Pour chaque personne | L'administrateur | **Le sien** (avec `sudo`), jamais celui de la personne | `bash ~/BipAgents/install.sh family add Léa` |
| La personne | — | — | Rien sur le serveur : Tailscale dans ton tailnet, l'app, son QR code |

### `family add`, étape par étape (Linux)

À lancer **dans le terminal de l'administrateur**. La commande affiche chaque étape `[n/4]` :

1. **Son compte Linux** (`lea`, ou celui donné par `--account`) : créé s'il n'existe pas, avec ses plages
   d'identifiants pour les conteneurs sans droits admin (le navigateur des agents) et « linger » (ses services
   continuent quand elle n'est pas connectée). Chaque commande `sudo` est affichée et confirmée avant ; rien n'est
   demandé si le compte est déjà prêt. `--dry-run` ne fait qu'afficher ces commandes.
2. **Son installation, dans son compte** : pas besoin de te connecter à son compte (pas de `ssh lea@…`). Réponds
   `y` et elle s'y lance par `sudo`, ses questions s'affichant **dans ton terminal** (le modèle, ses premiers agents,
   le navigateur visible). Elle n'a rien à taper. Elle se termine par son **QR code**. Réponds `N` pour obtenir la
   commande et la lancer plus tard.
3. **Publier ses ports sur le tailnet** : la commande propose de lancer les `sudo tailscale serve` (`y`), ou les
   affiche.
4. **Son téléphone, dans TON tailnet** : celui où est le serveur. Un compte Tailscale à elle crée un tailnet à elle, où
   l'app ne trouve pas le serveur. Donc :
   1. invite-la dans la [console Tailscale](https://login.tailscale.com/admin/users) › Invite users (son e-mail) ;
   2. sur son téléphone, elle accepte l'invitation, puis dans l'app Tailscale : icône de profil › Add account › connexion
      avec l'e-mail invité › choisir ton tailnet ;
   3. une fois le serveur listé dans l'app Tailscale : l'app BipAgents › « + » › Scanner le
      QR code.

   Plus simple, mais son téléphone devient alors un de tes appareils : connecter Tailscale avec ton propre compte. Le QR
   code à nouveau :
   `bipagents qr lea`.

L'installateur parle anglais. Les agents répondent dans la langue qu'on leur écrit ; celle dans laquelle ils
écrivent d'eux-mêmes (routines, comptes rendus) se règle par agent dans l'app, celle du téléphone par défaut.

Sous macOS, crée son compte dans Réglages Système ; elle colle la ligne affichée dans **sa propre** session. Les
services tournent tant que le compte est ouvert (ouverture de session automatique sur un Mac mini qui sert de serveur).

## Serveurs de l'offre : ce qui arrive tout prêt

Ce qui est identique sur chaque serveur est construit une fois par GitHub Actions, plus sur chaque serveur :

| Quoi | Construit par | Où le serveur le prend | Sinon |
|---|---|---|---|
| Hermes partagé pour les places qui l’utilisent encore (`shared_hermes.py`) | « Shared Hermes (ready-made) » | release `hermes-<version>`, dépaquetée dans `/opt/bipagents/hermes/<version>` | construit sur le serveur, comme avant |
| Le navigateur des agents (`browser/`) | « Server images », refait chaque nuit quand Chrome ou Fedora ont du neuf | `ghcr.io/bipagents/bipagents-browser:<clé>` | tiré par le compte, sinon construit par lui |
| Le bac à sable de BipAgents pour le moteur Rust | « Server images » | `ghcr.io/bipagents/bipagents-sandbox:<clé>` | vérifié dans le compte par `rust_sandbox.py` |
| Le bac à sable de Hermes | « Server images » (un miroir) | `ghcr.io/bipagents/hermes-sandbox:desktop` | Docker Hub |
| Le bridge | « Bridge binaries (Rust) » | release `bridge-<clé>` (Linux d'abord ; la version Mac, ajoutée ensuite, ne retient aucun serveur) | — |

Au premier démarrage d’un serveur ordinaire, root peut préparer Hermes pour les anciennes places et récupérer
les images des conteneurs (`user-data.yaml`). Une nouvelle place en 1.3 utilise le moteur Rust de BipAgents.
Seules les places qui utilisent encore Hermes pointent vers `/opt/bipagents/hermes`. Chaque compte lit les images
partagées via son `~/.config/containers/storage.conf` (`additionalimagestores`,
avec fuse-overlayfs), après avoir vérifié qu'elles tournent bien sous ce compte. Le magasin reste à root : chaque compte
le lit par sa propre vue, `/var/lib/bipagents/views/<compte>`, un montage lié en lecture seule et « idmappé » qui montre
les identifiants du magasin tels que le podman sans root de ce compte les voit (monté par `shared-images pull`/`views`,
puis à chaque démarrage par `bipagents-image-views.service`). Une seule copie sur le disque pour toutes les places.
Une nouvelle place peut réutiliser ces téléchargements
(`add-seat.sh` → `seat-agent.py --prepare`). Les voix étaient déjà partagées (un seul Pocket par serveur).

### Des places protégées les unes des autres sur un serveur partagé

Plusieurs personnes partagent un serveur ; une place qui remplit son disque ou sa mémoire ne doit jamais faire tomber
les autres (`installer/cloud/seat-agent.py`, 2026-10-30) :

- **Disque : 5 Go par place, comme son propre disque.** Le dossier personnel de chaque place est une image ext4 de
  5 Go (`/var/lib/bipagents/places/<compte>.img`, creuse : elle ne prend sur le serveur que ce que la place a écrit),
  montée sur `/home/<compte>` avant ses services. Tout ce que la place écrit est dedans (son stockage podman, donc ce
  qu'un agent installe dans son bac à sable, ses navigateurs, son espace chiffré) : `df` y montre 5 Go, et une place
  pleine reçoit « plus de place » sur son disque seulement. Les nouvelles places l'ont avant leur installation
  (`add-seat.sh`, `user-data.yaml` → `seat-agent.py --own-disk <n>`) ; celles installées avant y passent à leur
  prochain ordre de mise à jour (la copie arrête leurs services une minute ou deux ; l'ancien dossier est gardé
  7 jours). Toutes les 5 minutes : à 80 %, une note à ses agents (faire de la place, ou en demander) ; à 95 %, le
  guichet prévient Kerfy une fois ; une place pas encore sur son propre disque est mesurée avec `du` contre les mêmes
  5 Go et, au-delà de 95 %, son pont met en pause l'espace de travail de ses agents (rien n'est effacé) jusqu'à
  repasser sous 90 %.
- **Mémoire et processeur : une part souple, un plafond dur.** Le `user-<uid>.slice` de chaque place : `MemoryHigh`
  = 80 % de la mémoire ÷ les places, comptées au plus jusqu'au `max_places` du serveur (au moins 768 Mo ; au-delà
  la place ralentit ; une place de réserve vide n'a que 384 Mo et 1 Go d'échange, 02/12), `MemoryMax` 128 Mo plus
  haut et
  `MemorySwapMax` le reste de sa part. La part : (mémoire + échange − 1 Go, le zram compté pour moitié) ÷ les places,
  jamais moins de 2 Go (l'usage normal d'une personne : à 6-7 places sur 8 Go, les parts dépassent alors le serveur)
  ni plus de la moitié du serveur. Une place bloquée à son plafond (échange plein, programmes en attente de mémoire)
  perd le programme qui tient le plus de mémoire, jamais le pont, Hermes, Pocket ni la sauvegarde (01/12 : une place
  avait rempli tout l'échange d'un VPS-1 ; 02/12 : restic arrêté en route bloquait les sauvegardes
  d'une place). `CPUWeight` égal, `TasksMax` 8192.
- **Les agents le savent** (places de l'offre seulement) : leur espace est petit, les gros outils n'y rentrent pas,
  proposer GitHub Actions ou un service en ligne ; jamais de chiffres.

### Mesurer une installation (serveur jetable)

Avant et après, même hébergeur et même taille, un serveur neuf à chaque fois :

1. L'heure de la commande et celle où le serveur répond en SSH (le délai de livraison, à part).
2. `cloud-init analyze show` (ou le journal de post-installation de l'hébergeur) : paquets et mise à jour, puis `runcmd`.
3. `/var/log/bipagents-timeline.log` : `runcmd start`, `shared start` → `shared done` (préparation partagée, si activée),
   `install start` → `install done` ; pour chaque place en plus, `place <n> shared start` → `place <n> install done`.
4. `/var/log/bipagents-install.log` (et `-install<n>.log`) : chaque étape `[n/total]` donne son heure et le temps
   depuis le début ; la dernière ligne dit « installed in … ».
5. `/var/log/bipagents-shared-hermes.log` (« ready-made, downloaded in … s, unpacked in … s » ou « built here in …
   min ») et `/var/log/bipagents-images.log`.
6. Depuis l'app : du paiement à « prêt » sur le téléphone, puis de l'appairage à la première réponse.
7. Disque : `du -sh /opt/bipagents/hermes /var/lib/bipagents/images /home/*/.local/share/containers` ; le stockage
   d'images de chaque compte doit rester petit (`sudo -iu bip2 podman images` les montre en lecture seule, `R/O`).

Les chiffres « avant » : 18 min pour une installation complète (DigitalOcean, 2026-10-19) ; 13,5 min pour une
première place et 10,5 min pour la deuxième (test à 2 places).

## Fichiers

- `install.sh` (racine du dépôt) : récupère le dépôt et Python (uv), puis lance l'installateur. L'environnement
  propre de l'installateur (`installer/.venv`, `installer/requirements.txt`) est celui avec lequel ses minuteries et
  le bridge le lancent.
- `bipinstall/` : `detect.py` (la machine), `models.py` (trouver et tester le modèle), `plan.py` (le profil et sa
  mémoire), `ports.py`, `hermes.py` (Hermes par ses propres commandes), `stack.py` (bridge, voix, services),
  `rustbridge.py` (les binaires du bridge), genres d'agents dans `bridge-rs/assets/agent_templates.yaml` (lus par
  `souls.py`, embarqués dans le bridge).
- Tests : `python -m pytest installer/tests` (sans réseau, rien d'installé).
