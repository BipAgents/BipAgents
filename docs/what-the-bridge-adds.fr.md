[🇬🇧 English](what-the-bridge-adds.md) · 🇫🇷 Français · [🇩🇪 Deutsch](what-the-bridge-adds.de.md) · [🇪🇸 Español](what-the-bridge-adds.es.md) · [🇳🇱 Nederlands](what-the-bridge-adds.nl.md)

# Le moteur et le bridge de BipAgents

Depuis la 1.3, `bipbridge` intègre le [moteur Rust de BipAgents](../bridge-rs/src/agent_runtime/).
Le moteur appelle le modèle, exécute les outils et conserve la mémoire et les conversations. Le bridge relie les
apps, transmet les notifications et demande ton accord. Tu peux installer BipAgents sans Hermes.

Tu utilises [Hermes Agent](https://github.com/NousResearch/hermes-agent), le projet libre de Nous Research ?
Choisis les profils à partager. Les deux moteurs utilisent la même mémoire et les mêmes discussions.
Ton Hermes garde ses outils externes et ses routines. BipAgents ne copie pas ces routines et ne redémarre
pas ta passerelle. Si tu avais relié la 1.2 à ton Hermes, [tu choisis quand basculer](../installer/README.fr.md#si-tu-as-déjà-hermes).

## Outils et autorisations

Le moteur contrôle les outils (`tools.rs`) et isole les commandes quand c’est possible (`sandbox_exec.rs`). À côté d’Hermes, il désactive les commandes sans bac à sable. Le coffre et le navigateur en direct exigent l’isolation. Le bridge garde tes décisions dans `approvals_log.rs`.

## Le téléphone d'abord

- **Voix.** `live_calls.rs` mène les appels Live ; `textproc.rs` découpe le
  markdown en phrases ; `tts.rs` ordonne les moteurs (Pocket TTS sur CPU, ou le serveur de voix de la
  personne) ; `voices.rs` donne sa voix à chaque agent. Le texte est préparé pour la parole : `numbers_fr.rs`,
  `speech_intl.rs` (anglais, espagnol, allemand, néerlandais), `durations.rs`, `pronounce.rs`, `pronunciations.rs`.
- **Appels Live.** `live_brief.rs` démarre un appel depuis un court résumé de la conversation au lieu de 100k jetons
  d'historique ; `live_calls.rs` remet ce que l'appel a fait dans la conversation.
- **Notifications.** `push.rs` (APNs, `apns.rs` ; Android, `fcm.rs`) scelle le nom de l'agent et ses mots pour la clé
  du téléphone (`push_runs/seal.rs`), avec seulement une ligne neutre en clair : Apple, Google et le relais ne les
  voient jamais ; `relay.rs` et le [`relay/`](../relay/) séparé transmettent les notifications de toutes les
  installations. `runs.rs` transforme une approbation que personne ne regarde en notification ; `agent_notify.rs`
  règle cela par agent ; `live_activities.rs` affiche un long travail sur l'écran verrouillé et la Dynamic Island.
- **Rien de perdu.** `outbox.rs` et `cronwatch.rs` mettent les messages des agents et la réponse de chaque routine dans
  une boîte d'envoi (`store.rs`), audio prêt.
- **Joindre la maison.** Par Tailscale, ou `lan.rs` : une porte HTTPS épinglée sur le réseau local quand Internet est
  coupé. `device_keys.rs` donne une clé à chaque appareil ; `guard.rs` compte les mauvaises clés.

## Plusieurs agents par personne

- `agents_admin.rs` crée, modifie et supprime les agents depuis l'app ; `agent_pool.rs` garde des profils de réserve
  pour qu'un nouvel agent soit prêt en 2 secondes environ ; `souls.rs` donne à chaque type d'agent sa personnalité de
  départ ; `guide.rs` et `guide_team.rs` proposent les premiers agents ou toute une équipe en une carte ;
  `agent_groups.rs` les range (Perso, Pro…).
- `browsers.rs` lance le vrai Chrome de chaque agent dans son conteneur ; `browser_mcp.rs` démarre ses outils à
  l'usage ; `desktop.rs`, `desktop_page.rs` et `desktop_read.rs` le montrent dans l'app et laissent la personne
  reprendre la main.

## Sécurité

- **Ce qui sort.** `send_check.rs` et `send_guard.rs` : le web est libre, sans carte à valider, mais une vérification
  rapide (sans appel au modèle) refuse un site des listes publiques d'hameçonnage et d'arnaques, ainsi qu'un numéro de
  carte, une clé d'API, une clé privée ou un long bloc codé qui partirait dans un formulaire ou une adresse ; l'agent
  le dit en une phrase. `heavy_work.rs` fait
  demander les agents avant une grosse installation ou compilation sur un serveur partagé ; `body_limit.rs` limite la
  taille des requêtes ; `beneath.rs` garde l'accès aux fichiers d'un bac à sable sous son dossier.
- **Paiements.** `cards.rs`, `card_pay.rs`, `card_fill.rs` : cartes virtuelles plafonnées, chaque paiement approuvé ;
  `handover.rs` : « l'agent prépare, tu paies » ; `link_wallet.rs` : le portefeuille Link de Stripe aux États-Unis et
  au Canada.

## Mémoire, Carnet, salons et famille

- `notebook/` est le Carnet : les personnes, sujets, tâches, dossiers et voyages dont la personne a parlé à ses
  agents, rangés et lisibles ; `archives/` indexe de gros tas de documents ; `message_search.rs` cherche dans toutes
  les conversations.
- `rooms.rs`, `rooms_handoff.rs`, `rooms_memory.rs`, `rooms_remote.rs` : discussions de groupe entre agents, y compris
  l'agent d'un proche.
- `households.rs` (avec `door_tls.rs`) relie volontairement deux installations ; `family_agent.rs`,
  `family_news.rs`, `agent_shares.rs`, `meet.rs` : un agent commun à la famille, des nouvelles transmises seulement
  après accord, des agents partagés, deux agents qui trouvent une date. `read_shares.rs`, `project_agent.rs`,
  `friends_cards.rs` (avec `shared_expenses.rs`) et `templates.rs` (avec `templates_scrub.rs`) partagent une conversation en lecture, l'agent d'une
  occasion ou un agent comme modèle.

## Connecteurs et tes données

- Courrier : `mailbox.rs` (toute boîte IMAP), `mail_scan.rs`, `mail_tidy.rs` ; l'adresse propre d'un agent :
  `agent_email.rs`, `agent_email_smtp.rs`.
- Données du téléphone, partagées seulement avec les agents choisis : `calendar.rs`, `caldav.rs`, `contacts.rs`,
  `reminders.rs`, `health.rs`, `phone_asks.rs`, `phone_rights.rs`.
- Imports : `notes_import.rs`, `whatsapp_import/`, `assistant_import.rs` (un agent venu d'un autre assistant).
- Services : `services.rs` (serveurs MCP du catalogue de l'app), `connections.rs` (connexion OAuth 2.1, aucune clé à
  coller), `connectors.rs` et `connectors_run.rs` (connecteurs écrits par un agent, lancés dans son bac à sable),
  `watchers.rs`.
- Outils servis en MCP à chaque agent (`agent_tools.rs`, `mcp_sessions.rs`) : audio et podcasts, `weather.rs`,
  `routes.rs`, cartes.

## Fichiers, pages et cartes

- `files.rs` range ce que la personne envoie (feuille de partage comprise) là où le bac à sable de l'agent peut le
  lire ; `files_kept.rs` règle la durée de conservation. `media.rs`, `sent_files.rs`, `give_file.rs`, `made_files.rs`
  et `cited_files.rs` font qu'un fichier fait ou cité par l'agent arrive vraiment à la personne.
- `pages.rs` : tableaux de bord, suivis et petits outils que l'agent écrit en un fichier HTML, verrouillés par une
  Content-Security-Policy (pas de réseau, pas de formulaires) avant d'être affichés.
- `maps.rs`, `map_tiles.rs`, `map_route.rs` : cartes OpenStreetMap via le bridge, cartes interactives, vrais trajets
  par les rues ; `favicons.rs` récupère les icônes des sites à la place du téléphone.

## Travail en autonomie

- `jobs.rs` : tâches de fond avec un budget en euros choisi avant, compté comme le crédit IA (lectures du cache à
  leur prix, `task_cost.rs`), pause et reprise ; `handback.rs`
  rapporte le compte rendu dans la conversation d'origine.
- `cronwatch.rs` livre la réponse de chaque routine dans l'app ; `autonomous.rs` liste tout ce que les agents font sans
  qu'on le leur demande ; `storage_watch.rs` fait demander aux agents quoi garder ; `space_tidy.rs` efface tout seul ce
  qui est temporaire dans leur espace (vieux brouillons, dossier d'une tâche finie, vieux téléchargements, caches),
  jamais les fichiers de la personne ; `feature_tips.rs` fait découvrir les fonctions au fil du temps.

## Maîtrise des coûts

- `model_route.rs` fixe un seul fournisseur chez EUrouter pour que son cache serve (entrée en cache à environ 17,5 %
  du prix) ; `model_choice.rs` laisse choisir un modèle par agent à qui s'auto-héberge.

- Quand le crédit de la semaine et les éventuelles recharges sont
  épuisés, `credit.rs` met en pause les tâches automatiques. Le pont laisse passer les conversations.

## Anciennes installations avec Hermes

La comparaison et les notes sur les correctifs concernent la passerelle Hermes en 1.2. Le moteur Rust fonctionne sans ces correctifs.

<details>
<summary>1.2 · Hermes Agent</summary>

## En un coup d'œil

| Domaine | Hermes seul | Hermes + autres clients | Bridge BipAgents |
|---|---|---|---|
| Lui parler | terminal, passerelles de discussion, API Runs | une fenêtre de discussion (app de bureau, Telegram…) | apps iPhone, iPad et Android, notes vocales, appels Live mains libres |
| Voix | aucune | aucune, ou celle de la plateforme | une voix par agent, phrase par phrase pendant la réponse, texte préparé pour la parole en 5 langues |
| Hors de l'app | les messages de la passerelle | les notifications de la plateforme | notifications dont le texte est scellé pour ton téléphone, approbations et questions depuis l'écran verrouillé, Live Activities |
| Plusieurs agents | profils, réglés à la main | souvent un agent à la fois | agents créés en 2 s depuis l'app, chacun avec son bac à sable, son navigateur, ses outils, sa voix et la langue de sa mémoire |
| Navigation | un outil navigateur | idem | le vrai Chrome de chaque agent, regardé en direct et repris en main depuis le téléphone |
| Sécurité | approbations, `approvals.deny`, bac à sable docker | idem | approbations toujours demandées et dites simplement, bacs à sable sans tes dossiers, sites dangereux connus et fuites de secrets bloqués, échanges entre agents limités, coffre en écriture seule, frein anti-boucle |
| Mémoire | fichiers de mémoire, compétences | idem | un Carnet lisible, éditeur de mémoire, mémoire commune, discussions de groupe, agents de la famille |
| Tes données | ce que les outils atteignent | idem | boîtes mail, agendas, contacts, rappels, santé, imports de notes et WhatsApp, connecteurs avec OAuth |
| Résultats | texte et fichiers | texte et fichiers | pages verrouillées hors ligne, cartes, podcasts, fichiers remis où que l'agent les ait écrits |
| Travail en autonomie | tâches cron | idem | tâches de fond avec budget, veilleurs, réponse de chaque routine dans l'app, une liste de tout ce qui tourne seul |
| Coût | ce que coûte le modèle | idem | régime de jetons, fournisseur fixé pour le cache, consommation par appel, crédit, budgets, mise en veille |
| Installer et garder | installation, puis réglages à la main | idem | une commande, mises à jour, sauvegardes, restaurations, déménagements entre serveurs |
| Offre hébergée | — | — | un espace par personne sur les serveurs de Kerfy Studio : son certificat, une porte sur le port 443, crédit et sauvegardes |

## Installation, sauvegardes et déménagements

- L'installateur ([`installer/`](../installer/)) met en place Hermes, le bridge, les voix et les bacs à sable en une
  commande, et les met à jour. `place_backup.rs` expose les sauvegardes et leur clé ; `place_import.rs` fait venir ton
  propre Hermes ; `place_move.rs` déménage un espace vers un autre serveur ; `ssh_keys.rs` garde les espaces de l'offre
  fermés au SSH.
- `space.rs` : l'espace chiffré au repos (désactivé par défaut).

## L'offre tout compris

Sur les serveurs de Kerfy Studio, chaque personne a un **espace** : son compte, son Hermes et son bridge.
`cloud_setup.rs` installe un nouvel espace à partir d'un serveur prêt ; `place_cert.rs` lui obtient un vrai certificat
Let's Encrypt sous `<label>.p.bipagents.com` ; `proxy_header.rs` permet à chaque espace de répondre sur le port 443
derrière un routeur SNI (beaucoup de réseaux bloquent les autres ports) ; `credit.rs` et `beta_measures.rs` parlent au
guichet, le service de comptes et de facturation de Kerfy Studio (un dépôt privé, hors de celui-ci).

## Les patches Hermes que nous portons

Quelques changements dont les apps ont besoin ne sont pas encore dans Hermes. Ils sont dans
[`hermes/patches/`](../hermes/patches/README.md), au-dessus de la version stable épinglée (`BASE` : v0.23.6), et
l'installateur les applique.

| Patch | Pourquoi |
|---|---|
| 0005 le coffre remplit après un redémarrage du navigateur | les connexions marchent encore après la fermeture du navigateur de l'agent |
| 0007 `browser.vault_only` | les agents avec leur propre navigateur visible gardent le coffre sans le navigateur de Hermes |
| 0008 fuseau horaire dans le terminal, suivi sans redémarrage | `date` et les scripts donnent l'heure de la personne ; un nouveau fuseau s'applique tout de suite |
| 0009 recherche d'outils `!nom`, catégories de compétences compactes | le régime de jetons : certains outils gardés en direct, les compétences rares par leur nom seulement |
| 0010 réponses vides | les appels d'outils écrits en texte par un modèle deviennent de vrais appels ; les nouvelles tentatives changent la requête |
| 0011 titres avec GLM | GLM répond vide aux appels sans réflexion, donc les titres demandent une réflexion « low » |
| 0013 résultats MCP : mots de passe du coffre effacés | un mot de passe ne revient jamais au modèle par un résultat d'outil |
| 0015 ancre temporelle | l'heure actuelle voyage avec chaque message |
| 0016 un seul `message_agent`, celui du bridge | chaque message entre agents passe par les contrôles du bridge |
| 0017 coordonnées | les adresses du coffre portent un nom, un téléphone et un e-mail |
| 0018 tours d'invités | le tour d'un proche n'a que les outils de l'invité et pas de USER.md |
| 0020 consommation par appel dans l'API Runs | le vrai coût de chaque appel au modèle, pour les budgets |
| 0021 la conversation principale reste celle de l'app | la conversation principale de chaque agent garde son affichage en direct et son historique |
| 0022 les outils dans un ordre fixe | les agents et les routines partagent le cache de prompt du fournisseur |
| 0023 un prompt système stable d'une conversation à l'autre | le cache de prompt sert d'une conversation à la suivante |
| 0024 des outils refusés le temps d'un tour | en appel Live, l'agent parle au lieu de fabriquer des fichiers ou de lancer un long travail |
| 0025 un deux-points en pleine phrase ne retient plus la réponse | les réponses en français s'affichent mot à mot |
| 0026 `todo.updated` dans l'API Runs | l'app montre la liste de tâches de l'agent pendant qu'il travaille |
| 0027 un tour refusé par le filtre de sécurité ne bloque plus sa conversation | le message suivant reçoit une réponse après un refus |

**Comment nous les proposons en amont.** La série est une branche git au-dessus de Hermes, exportée avec
`scripts/hermes-patches.sh` (`branch`, `export`, `check`) : un commit par patch, des noms stables, les mêmes octets à
chaque fois. Passer à un Hermes plus récent, c'est rebaser cette branche, puis une nouvelle `BASE`. Un patch disparaît
dès que Hermes fait la même chose : 0001 (clarify dans l'API Runs) et 0004 (images gardées pour les questions
suivantes) sont partis quand la v0.22.5 a eu les siens ; 0006 et 0019 sont partis avec la v0.23.1, puisque le
bridge porte lui-même les messages entre agents et les routines. 0005 est proposé en amont
(NousResearch/hermes-agent#136660), le correctif du changement d'heure aussi (#146444) ; les petits patches généraux
(0027, 0025, 0020, 0026, 0011, 0017, le `!nom` de 0009, 0013) sont les prochains candidats. Le détail de chaque patch : [`hermes/patches/README.md`](../hermes/patches/README.md).

</details>
